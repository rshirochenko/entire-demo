use std::io::Read;
use std::sync::OnceLock;
use std::time::Duration;

use num_bigint::BigUint;
use reqwest::blocking::Client;
use rust_decimal::Decimal;
use serde_json::{json, Value};

use crate::HttpResponse;

const RATE_SERVICE: &str = "https://api.frankfurter.dev/v2/rate";
const MAX_BODY_BYTES: u64 = 16 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq, Eq)]
enum ConversionError {
    Parameters,
    UnsupportedPair,
    Service,
    AmountOutOfRange,
}

fn parse_rate(raw: &str) -> Option<Decimal> {
    if raw.starts_with('-') {
        return None;
    }
    let (base, exponent) = match raw.split_once(['e', 'E']) {
        Some((base, exponent)) => (base, exponent.parse::<i32>().ok()?),
        None => (raw, 0),
    };
    let (integral, fractional) = base.split_once('.').unwrap_or((base, ""));
    let coefficient = format!("{integral}{fractional}");
    let coefficient = coefficient.trim_start_matches('0');
    let digits = coefficient.trim_end_matches('0');
    if digits.is_empty() || digits.len() > 29 {
        return None;
    }
    let scale =
        fractional.len() as i64 - i64::from(exponent) - (coefficient.len() - digits.len()) as i64;
    if !(-28..=28).contains(&scale) {
        return None;
    }
    let mut decimal = digits.to_owned();
    if scale < 0 {
        decimal.push_str(&"0".repeat((-scale) as usize));
    } else if scale > 0 {
        decimal = format!("{decimal:0>width$}", width = scale as usize + 1);
        decimal.insert(decimal.len() - scale as usize, '.');
    }
    Decimal::from_str_exact(&decimal).ok()
}

fn converted_amount(amount: Decimal, rate: Decimal) -> Result<String, ConversionError> {
    // Keep the full coefficient product so fixed-width decimal math cannot round twice.
    let product = BigUint::from(amount.mantissa() as u128) * BigUint::from(rate.mantissa() as u128);
    let scale = amount.scale() + rate.scale();
    let ten = BigUint::from(10_u8);
    let maximum = BigUint::from(Decimal::MAX.mantissa() as u128) * ten.pow(scale);
    if product > maximum {
        return Err(ConversionError::AmountOutOfRange);
    }
    let product = if scale > 6 {
        let divisor = ten.pow(scale - 6);
        (product + (&divisor / 2_u8)) / divisor
    } else {
        product
    };
    let scale = scale.min(6) as usize;
    let mut result = format!("{:0>width$}", product.to_str_radix(10), width = scale + 1);
    if scale > 0 {
        result.insert(result.len() - scale, '.');
        result = result
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned();
    }
    Ok(result)
}

impl ConversionError {
    fn response(self) -> HttpResponse {
        let (status_code, reason_phrase, message) = match self {
            Self::Parameters => (400, "Bad Request", "Invalid conversion parameters"),
            Self::UnsupportedPair => (400, "Bad Request", "Unsupported currency pair"),
            Self::Service => (502, "Bad Gateway", "Exchange rate service unavailable"),
            Self::AmountOutOfRange => (400, "Bad Request", "Conversion amount out of range"),
        };
        HttpResponse {
            status_code,
            reason_phrase,
            body: json!({ "error": message }).to_string(),
            allow_get: false,
        }
    }
}

#[derive(Debug)]
struct Conversion {
    from: String,
    to: String,
    amount: Decimal,
}

impl Conversion {
    fn parse(target: &str) -> Result<Self, ConversionError> {
        let query = target
            .split_once('?')
            .map(|(_, query)| query)
            .ok_or(ConversionError::Parameters)?;
        let mut from = None;
        let mut to = None;
        let mut amount = None;
        for part in query.split('&') {
            let (key, value) = part.split_once('=').ok_or(ConversionError::Parameters)?;
            let key = decode_query_component(key)?;
            let value = decode_query_component(value)?;
            let field = match key.as_str() {
                "from" => &mut from,
                "to" => &mut to,
                "amount" => &mut amount,
                _ => return Err(ConversionError::Parameters),
            };
            if field.replace(value).is_some() {
                return Err(ConversionError::Parameters);
            }
        }
        let currency = |value: Option<String>| {
            value
                .filter(|code| code.len() == 3 && code.bytes().all(|b| b.is_ascii_alphabetic()))
                .map(|code| code.to_ascii_uppercase())
                .ok_or(ConversionError::Parameters)
        };
        let amount = amount.ok_or(ConversionError::Parameters)?;
        let (integral, fractional) = amount
            .split_once('.')
            .map_or((amount.as_str(), None), |(i, f)| (i, Some(f)));
        if integral.is_empty()
            || integral.len() > 18
            || !integral.bytes().all(|b| b.is_ascii_digit())
            || fractional.is_some_and(|f| {
                f.is_empty() || f.len() > 6 || !f.bytes().all(|b| b.is_ascii_digit())
            })
        {
            return Err(ConversionError::Parameters);
        }
        Ok(Self {
            from: currency(from)?,
            to: currency(to)?,
            amount: Decimal::from_str_exact(&amount).map_err(|_| ConversionError::Parameters)?,
        })
    }

    fn convert(&self, rate: Rate) -> Result<HttpResponse, ConversionError> {
        let converted = converted_amount(self.amount, rate.value)?;
        Ok(HttpResponse {
            status_code: 200,
            reason_phrase: "OK",
            body: json!({
                "from": self.from,
                "to": self.to,
                "amount": self.amount.normalize().to_string(),
                "rate": rate.value.normalize().to_string(),
                "converted_amount": converted,
                "rate_date": rate.date,
            })
            .to_string(),
            allow_get: false,
        })
    }
}

fn decode_query_component(value: &str) -> Result<String, ConversionError> {
    let mut decoded = Vec::with_capacity(value.len());
    let mut bytes = value.bytes();
    while let Some(byte) = bytes.next() {
        decoded.push(match byte {
            b'+' => b' ',
            b'%' => {
                let hex = |byte: Option<u8>| {
                    byte.and_then(|b| (b as char).to_digit(16))
                        .ok_or(ConversionError::Parameters)
                };
                let high = hex(bytes.next())?;
                let low = hex(bytes.next())?;
                (high * 16 + low) as u8
            }
            byte => byte,
        });
    }
    String::from_utf8(decoded).map_err(|_| ConversionError::Parameters)
}

#[derive(Debug)]
struct Rate {
    value: Decimal,
    date: String,
}

impl Rate {
    fn parse(body: &[u8], from: &str, to: &str) -> Result<Self, ConversionError> {
        let data: Value = serde_json::from_slice(body).map_err(|_| ConversionError::Service)?;
        if data["base"].as_str() != Some(from) || data["quote"].as_str() != Some(to) {
            return Err(ConversionError::Service);
        }
        let date = data["date"]
            .as_str()
            .filter(|date| valid_date(date))
            .ok_or(ConversionError::Service)?;
        let raw = data["rate"]
            .as_number()
            .ok_or(ConversionError::Service)?
            .to_string();
        let value = parse_rate(&raw).ok_or(ConversionError::Service)?;
        Ok(Self {
            value,
            date: date.to_owned(),
        })
    }
}

fn valid_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !bytes
            .iter()
            .enumerate()
            .all(|(index, b)| matches!(index, 4 | 7) || b.is_ascii_digit())
    {
        return false;
    }
    let year = value[..4].parse::<u16>().unwrap();
    let month = value[5..7].parse::<u8>().unwrap();
    let day = value[8..].parse::<u8>().unwrap();
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        1..=12 => 31,
        _ => return false,
    };
    year > 0 && day > 0 && day <= days
}

fn new_client() -> Result<Client, reqwest::Error> {
    Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
}

fn fetch_rate(client: &Client, url: &str, from: &str, to: &str) -> Result<Rate, ConversionError> {
    let response = client
        .get(url)
        .send()
        .map_err(|_| ConversionError::Service)?;
    match response.status().as_u16() {
        200 => {}
        400 | 404 | 422 => return Err(ConversionError::UnsupportedPair),
        _ => return Err(ConversionError::Service),
    }
    let mut body = Vec::new();
    response
        .take(MAX_BODY_BYTES + 1)
        .read_to_end(&mut body)
        .map_err(|_| ConversionError::Service)?;
    if body.len() as u64 > MAX_BODY_BYTES {
        return Err(ConversionError::Service);
    }
    Rate::parse(&body, from, to)
}

pub(super) fn response_for(target: &str) -> HttpResponse {
    static CLIENT: OnceLock<Result<Client, reqwest::Error>> = OnceLock::new();
    let response = (|| {
        let conversion = Conversion::parse(target)?;
        let client = CLIENT
            .get_or_init(new_client)
            .as_ref()
            .map_err(|_| ConversionError::Service)?;
        let url = format!("{RATE_SERVICE}/{}/{}", conversion.from, conversion.to);
        let rate = fetch_rate(client, &url, &conversion.from, &conversion.to)?;
        conversion.convert(rate)
    })();
    response.unwrap_or_else(ConversionError::response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::thread;

    const RATE: &str = r#"{"base":"USD","quote":"EUR","date":"2026-12-02","rate":0.91704}"#;

    fn fixture(
        status: u16,
        headers: &str,
        body: String,
        delay: Duration,
    ) -> (String, thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v2/rate/USD/EUR", listener.local_addr().unwrap());
        let headers = headers.to_owned();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let request_line = line.clone();
            loop {
                line.clear();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
            }
            thread::sleep(delay);
            let _ = write!(
                stream,
                "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
                body.len()
            );
            request_line
        });
        (url, server)
    }

    #[test]
    fn converts_provider_response_with_decimal_strings() {
        let conversion = Conversion::parse("/convert?from=usd&to=eur&amount=100.000000").unwrap();
        let (url, server) = fixture(200, "", RATE.to_owned(), Duration::ZERO);
        let rate = fetch_rate(
            &new_client().unwrap(),
            &url,
            &conversion.from,
            &conversion.to,
        )
        .unwrap();
        let response = conversion.convert(rate).unwrap();
        assert_eq!(response.status_code(), 200);
        assert_eq!(response.allow(), None);
        assert_eq!(
            serde_json::from_str::<Value>(response.body()).unwrap(),
            json!({
                "from": "USD", "to": "EUR", "amount": "100",
                "rate": "0.91704", "converted_amount": "91.704", "rate_date": "2026-12-02",
            })
        );
        assert_eq!(server.join().unwrap(), "GET /v2/rate/USD/EUR HTTP/1.1\r\n");
    }

    #[test]
    fn rounds_product_once_at_six_fractional_digits() {
        for (amount, rate, expected) in [
            ("0", "0.91704", "0"),
            ("0.000001", "0.5", "0.000001"),
            ("0.000001", "0.4999999999999999999999999999", "0"),
            ("1", "0.1234567890123456789012345678", "0.123457"),
        ] {
            let conversion =
                Conversion::parse(&format!("/convert?from=USD&to=EUR&amount={amount}")).unwrap();
            let parsed_rate = Rate {
                value: Decimal::from_str_exact(rate).unwrap(),
                date: "2026-12-02".to_owned(),
            };
            let response = conversion.convert(parsed_rate).unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(response.body()).unwrap()["converted_amount"],
                expected,
                "amount={amount}, rate={rate}",
            );
        }
    }

    #[test]
    fn accepts_decoded_parameters_at_amount_limits() {
        let conversion =
            Conversion::parse("/convert?%66rom=%55SD&to=EUR&amount=999999999999999999%2E999999")
                .unwrap();
        assert_eq!(conversion.from, "USD");
        assert_eq!(conversion.amount.to_string(), "999999999999999999.999999");
    }

    #[test]
    fn rejects_invalid_parameter_structure_and_encoding() {
        for target in [
            "/convert",
            "/convert?from=USD&amount=1",
            "/convert?from=USD&to=EUR&amount=",
            "/convert?from=USD&to=EUR&amount=1&%61mount=2",
            "/convert?from=USD&to=EUR&amount=1&date=2026-12-01",
            "/convert?from=USD&to=EUR&amount=1&broken",
            "/convert?from=US&to=EUR&amount=1",
            "/convert?from=U%2FS&to=EUR&amount=1",
            "/convert?from=%FF&to=EUR&amount=1",
            "/convert?from=USD&to=EUR&amount=%",
            "/convert?from=USD&to=EUR&amount=%GG",
        ] {
            let response = response_for(target);
            assert_eq!(response.status_code(), 400, "{target}");
            assert_eq!(
                response.body(),
                r#"{"error":"Invalid conversion parameters"}"#
            );
        }
    }

    #[test]
    fn rejects_invalid_amount_grammar_and_bounds() {
        for amount in [
            "-1",
            "%2B1",
            "1e2",
            "NaN",
            "1+",
            ".1",
            "1.",
            "1.2.3",
            "1000000000000000000",
            "0.0000001",
        ] {
            let target = format!("/convert?from=USD&to=EUR&amount={amount}");
            assert_eq!(
                Conversion::parse(&target).unwrap_err(),
                ConversionError::Parameters,
                "{amount}"
            );
        }
    }

    #[test]
    fn rejects_malformed_or_inconsistent_provider_data() {
        for body in [
            "not json",
            r#"{"base":"EUR","quote":"USD","date":"2026-12-02","rate":1}"#,
            r#"{"base":"USD","quote":"EUR","rate":1}"#,
            r#"{"base":"USD","quote":"EUR","date":"2026-02-29","rate":1}"#,
            r#"{"base":"USD","quote":"EUR","date":"2026-12-02","rate":"1"}"#,
            r#"{"base":"USD","quote":"EUR","date":"2026-12-02","rate":0}"#,
            r#"{"base":"USD","quote":"EUR","date":"2026-12-02","rate":-1}"#,
            r#"{"base":"USD","quote":"EUR","date":"2026-12-02","rate":1e100}"#,
            r#"{"base":"USD","quote":"EUR","date":"2026-12-02","rate":0.12345678901234567890123456789}"#,
            r#"{"base":"USD","quote":"EUR","date":"2026-12-02","rate":1.00000000000000000000000000001e0}"#,
        ] {
            assert_eq!(
                Rate::parse(body.as_bytes(), "USD", "EUR").unwrap_err(),
                ConversionError::Service,
                "{body}"
            );
        }
    }

    #[test]
    fn validates_calendar_dates_and_scientific_rates() {
        assert!(valid_date("2000-02-29"));
        for date in [
            "1900-02-29",
            "0000-01-01",
            "2026-04-31",
            "2026-13-01",
            "2026-01-00",
            "2026-1-01",
        ] {
            assert!(!valid_date(date), "{date}");
        }
        let body = RATE.replace("0.91704", "1e-7");
        assert_eq!(
            Rate::parse(body.as_bytes(), "USD", "EUR")
                .unwrap()
                .value
                .to_string(),
            "0.0000001"
        );
        assert_eq!(
            parse_rate("0.00000000000000000000000000001e28")
                .unwrap()
                .to_string(),
            "0.1"
        );
    }

    #[test]
    fn checks_supported_identity_pairs_and_overflow() {
        let conversion = Conversion::parse("/convert?from=USD&to=USD&amount=2").unwrap();
        let body = RATE.replace("EUR", "USD").replace("0.91704", "1");
        let rate = Rate::parse(body.as_bytes(), &conversion.from, &conversion.to).unwrap();
        let response = conversion.convert(rate).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(response.body()).unwrap()["converted_amount"],
            "2"
        );

        let conversion =
            Conversion::parse("/convert?from=USD&to=EUR&amount=999999999999999999").unwrap();
        let response = conversion
            .convert(Rate {
                value: Decimal::MAX,
                date: "2026-12-02".to_owned(),
            })
            .unwrap_err()
            .response();
        assert_eq!(response.status_code(), 400);
        assert_eq!(
            response.body(),
            r#"{"error":"Conversion amount out of range"}"#
        );
    }

    #[test]
    fn maps_provider_statuses_without_exposing_response_bodies() {
        let client = new_client().unwrap();
        for (status, expected) in [
            (400, ConversionError::UnsupportedPair),
            (404, ConversionError::UnsupportedPair),
            (422, ConversionError::UnsupportedPair),
            (429, ConversionError::Service),
            (500, ConversionError::Service),
        ] {
            let (url, server) = fixture(
                status,
                "",
                "private upstream detail".to_owned(),
                Duration::ZERO,
            );
            let error = fetch_rate(&client, &url, "AAA", "AAA").unwrap_err();
            assert_eq!(error, expected);
            let response = error.response();
            assert!(!response.body().contains("private"));
            server.join().unwrap();
        }
    }

    #[test]
    fn disables_provider_redirects() {
        let (url, server) = fixture(
            302,
            "Location: http://127.0.0.1:1/redirected\r\n",
            String::new(),
            Duration::ZERO,
        );
        assert_eq!(
            new_client()
                .unwrap()
                .get(url)
                .send()
                .unwrap()
                .status()
                .as_u16(),
            302
        );
        server.join().unwrap();
    }

    #[test]
    fn bounds_provider_body_and_request_duration() {
        let client = new_client().unwrap();
        let mut oversized = RATE.to_owned();
        oversized.push_str(&" ".repeat(MAX_BODY_BYTES as usize));
        let (url, server) = fixture(200, "", oversized, Duration::ZERO);
        assert_eq!(
            fetch_rate(&client, &url, "USD", "EUR").unwrap_err(),
            ConversionError::Service
        );
        server.join().unwrap();

        let (url, server) = fixture(
            200,
            "",
            RATE.to_owned(),
            REQUEST_TIMEOUT + Duration::from_millis(200),
        );
        assert_eq!(
            fetch_rate(&client, &url, "USD", "EUR").unwrap_err(),
            ConversionError::Service
        );
        server.join().unwrap();
    }
}

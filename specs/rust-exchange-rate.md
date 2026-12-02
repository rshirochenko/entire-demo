# Rust exchange-rate calculator

## Summary

Add `GET /convert?from=USD&to=EUR&amount=100` to the existing Rust HTTP server.
Fetch the latest available Frankfurter public reference rate and multiply it by
the requested amount with decimal arithmetic. Implement this spec only after
the requester approves it.

## Product behavior

1. Require exactly one `from`, `to`, and `amount` query parameter. Decode query
   parameters before validation. Reject missing, empty, duplicate, malformed,
   or unknown parameters with `400` and `{"error":"Invalid conversion parameters"}`.
2. Accept case-insensitive, three-letter ASCII currency codes. Return uppercase
   codes. Frankfurter determines which pairs are available; do not maintain a
   separate currency list.
3. Accept unsigned ordinary decimal amounts, including zero. Allow up to
   18 integral digits and six fractional digits. Require an integral digit and,
   when a decimal point is present, a fractional digit. Reject signs, exponents,
   whitespace, non-finite values, and amounts outside these bounds.
4. Return `200` with `from`, `to`, `amount`, `rate`, `converted_amount`, and
   `rate_date`. Return the three decimal fields as JSON strings to preserve their
   precision. Normalize insignificant trailing fractional zeros. Round the
   product once to at most six fractional digits, with midpoint ties away from
   zero. This is calculator precision, not currency minor-unit rounding.
5. Preserve the provider's observation date, including a previous business day.
   For a fixture rate of `0.91704` dated `2026-12-02`, converting `100` USD to EUR
   returns `{"from":"USD","to":"EUR","amount":"100","rate":"0.91704","converted_amount":"91.704","rate_date":"2026-12-02"}`.
6. Obtain same-currency rates from the provider too. Do not return a successful
   identity conversion for an unrecognized currency code.
7. Map provider `400`, `404`, and `422` responses to `400` with
   `{"error":"Unsupported currency pair"}`. Map transport errors, timeouts, other
   non-success statuses, invalid JSON, inconsistent pair data, invalid dates,
   non-positive rates, and unrepresentable rates to `502` with
   `{"error":"Exchange rate service unavailable"}`. Return `400` with
   `{"error":"Conversion amount out of range"}` if multiplication overflows.
   Never expose upstream response bodies or internal errors.
8. Return `405`, `Allow: GET`, and the existing method-error JSON for other methods
   on `/convert`, without contacting Frankfurter. Preserve `/ping`, `/multiply`,
   unknown-route behavior, JSON headers, and `HOST`/`PORT` configuration.

## Technical design

- Keep the existing `std::net` listener and thread-per-connection model.
  Route `/convert` in `rust/src/lib.rs:51` (`response_for`); put conversion
  parsing, provider access, and arithmetic in `rust/src/conversion.rs`.
- Add a reusable blocking HTTPS client with a five-second total request timeout
  and redirects disabled. Use `reqwest` with blocking and Rustls support.
  Always request `https://api.frankfurter.dev/v2/rate/{FROM}/{TO}`; query input
  cannot supply a host, scheme, path segment, provider, or date.
- Read at most 16 KiB of upstream response data; larger bodies produce `502`.
  Fetch one rate per valid conversion. Do not cache, retry, or return stale data
  in this first version.
- Use `rust_decimal` for parsing, checked multiplication, and rounding.
  Use `serde_json` with arbitrary-precision number parsing so a numeric provider
  rate never passes through `f32` or `f64`. Serialize response JSON with the
  JSON library. Accept only a matching pair, a valid calendar date in
  `YYYY-MM-DD` form, and an exactly representable positive decimal rate.
- Keep provider transport separable from calculation. Exercise HTTP transport
  with a local fixture server in tests; no automated test requires the public
  API. Reuse the same transport logic and client settings in production.
- Add the dependencies to `rust/Cargo.toml:7` and commit `rust/Cargo.lock`.
  Limit connection-wiring changes in `rust/src/main.rs:8` and
  `rust/src/lib.rs:93` to sharing the reusable client.
- Update the unknown-route Kani harness in `rust/src/lib.rs:204` to exclude the
  newly recognized `/convert` route. Do not change the assertions for genuinely
  unknown routes.
- Document the Rust-only endpoint, decimal-string response, errors, and reference
  rate limitations in `README.md`. Do not change the other language servers.

## Decisions

- The requester chose “Frankfurter public reference rates (free, no API key)”.
  Fixed demo rates would work offline but become stale. Caller-supplied rates
  would only provide arithmetic. Neither alternative is part of this change.
- The requester chose “Use this endpoint contract” for the GET query endpoint,
  nonnegative decimals, decimal-safe results up to six fractional digits, JSON
  validation errors, and no UI or historical rates.
- The requester chose “Write a spec for approval first”.
- Retain the existing server instead of migrating to an async web framework.
  The endpoint is bounded work; a framework migration adds unrelated scope.
- Use maintained HTTPS, JSON, and decimal libraries instead of implementing TLS
  or relying on binary floating-point arithmetic.

## Assumptions for approval

- Decimal strings, six-place input precision, 18 integral input digits, and
  midpoint-away-from-zero rounding define the initial numeric contract.
- Lowercase currency input is accepted; unknown query keys are rejected.
- The public service has no uptime guarantee. A failed lookup returns `502`
  instead of using a cache, a second provider, or fixed fallback rates.
- This unauthenticated demo endpoint retains the existing server's deployment
  model. Authentication, connection scheduling, and abuse protection are not
  expanded by this feature.

## Out of scope

- Historical rates, UI, storage, configurable rate sources, provider failover,
  and changes to the other language implementations.
- Live trading quotes, settlement rounding, tax/compliance guarantees, or fees.

## Validation criteria

- Run `cargo test --manifest-path rust/Cargo.toml`. Cover successful conversion
  with exact fixture output, lowercase codes, zero, same-currency validation,
  six-place midpoint rounding, input grammar/bounds, duplicate or missing
  parameters, unsupported pairs, overflow, and provider failure handling.
  Include a real TCP request through the Rust connection handler. Keep existing
  route tests passing. Use local fixtures for provider responses, malformed or
  oversized data, and timeout behavior.
- Run `cargo clippy --manifest-path rust/Cargo.toml --all-targets -- -D warnings`
  and `cargo build --manifest-path rust/Cargo.toml`.
- After the settled tests and checks, run
  `cargo fmt --manifest-path rust/Cargo.toml` once. Keep unrelated formatting
  changes out of the implementation.
- If Kani is installed, run `cargo kani` from `rust/`; otherwise record that
  formal verification was not run.
- Run the built server and request `/convert?from=USD&to=EUR&amount=100` against
  the public provider. Record the returned rate/date and verify the decimal
  product. Also verify a `400` invalid amount and `405` non-GET response on the
  real listener. If public-provider access is unavailable, report that limit;
  never treat a fixture-only success as a successful public-provider check.

## References

- [Frankfurter API documentation](https://frankfurter.dev/)
- [Single-pair endpoint](https://api.frankfurter.dev/v2/rate/USD/EUR)
- Existing implementation: `rust/src/lib.rs`, `rust/src/main.rs`,
  `rust/Cargo.toml`, and the Rust section of `README.md`.

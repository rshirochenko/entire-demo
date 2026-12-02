# Ping-pong API [New]

Small HTTP API with TypeScript, Go, Rust, and Python implementations.

## TypeScript

Run locally:

```bash
npm install
npm run dev
```

The server listens on port `3000` by default. Set `PORT` or `HOST` to change
the binding.

## Configuration

Keep the API key in your local environment; do not commit the real value:

```bash
export API_KEY="replace-with-your-api-key"
```

## Endpoint

```bash
curl http://localhost:3000/ping
# {"message":"pong","count":1}
```

Only `GET /ping` is supported. Unknown routes return `404`, and other methods
on `/ping` return `405`.

Each successful ping is logged with the current pong counter.

## Go

Run locally from the Go implementation directory:

```bash
cd go
go run .
```

Run its tests with `go test ./...`.

## Rust

Run locally from the Rust implementation directory:

```bash
cd rust
cargo run
```

Run its tests with `cargo test`.

### Currency conversion (Rust only)

```bash
curl 'http://localhost:3000/convert?from=USD&to=EUR&amount=100'
# {"from":"USD","to":"EUR","amount":"100","rate":"0.91704","converted_amount":"91.704","rate_date":"2026-12-02"}
```

Rates come from [Frankfurter](https://frankfurter.dev/). No API key is required.
The response includes the rate's observation date; it is a reference rate, not
a live trading quote. Actual rates and dates vary.

Supply exactly one `from`, `to`, and `amount` parameter. Currency codes are
case-insensitive three-letter codes supported by Frankfurter. Amounts must be
unsigned decimals with up to 18 integral digits and six fractional digits.
Zero is allowed; signs, exponents, and unknown query parameters are rejected.

`amount`, `rate`, and `converted_amount` are decimal strings. The converted
amount is rounded once to at most six fractional digits, with midpoint ties
away from zero. Trailing fractional zeros are removed. This is calculator
precision, not currency minor-unit rounding.

Errors use `{"error":"..."}` JSON: invalid parameters, unavailable currency
pairs, or arithmetic overflow return `400`; provider failures return `502`.
Other methods on `/convert` return `405` with `Allow: GET`.
The provider request times out after five seconds. Rates are not cached and
there is no fallback provider, so conversions require outbound HTTPS access.

Run formal verification with [Kani](https://model-checking.github.io/kani/):

```bash
cargo install --locked kani-verifier
cd rust
cargo kani
```

## Zig

Run locally with Zig 0.12 or newer:

```bash
cd zig
zig run main.zig
```

Run its tests with `zig test main.zig`.

## Python

Run locally with Python's standard library:

```bash
python -m python.server
```

Run the Python tests:

```bash
python -m unittest discover -s python -p 'test_*.py'
```

## Lua

The Lua implementation uses [LuaSocket](https://lunarmodules.github.io/luasocket/)
for its HTTP listener:

```bash
luarocks install luasocket
cd lua
lua server.lua
```

The server listens on port `3000` by default. Set `PORT` or `HOST` to change
the binding.

## Verify

```bash
npm test
```

## Implementations

The implementations live in:

- TypeScript: [`src/`](src/)
- Go: [`go/`](go/)
- Rust: [`rust/`](rust/)
- Zig: [`zig/`](zig/)
- Python: [`python/`](python/)
- Lua: [`lua/`](lua/)

Each implementation includes its own run and test instructions.

All implementations expose the same contract:

- `GET /ping` returns `200` with `{"message":"pong","count":n}` and
  increments the in-memory pong counter.
- Other methods on `/ping` return `405` with `Allow: GET`.
- Unknown routes return `404` with `{"error":"Not Found"}`.

# Benchmarks

What the gateway adds to a request. The provider is a stand-in on the same machine, so you need no key, and the numbers
hold no provider's or network's time. To repeat them:

```bash
cargo bench -p lang-api-gateway --bench overhead
```

It takes about a minute and a half once built, and prints the tables below. Close other programs first. Where the
limit on open files is low, as it is by default on macOS, raise it before:

```bash
ulimit -n 4096
```

## In short

- The gateway adds about 0.1 ms to a short request, and about 0.4 ms to a conversation of 100 kB. A model takes
  hundreds of milliseconds or more to answer.
- Redaction reads all of the text: it adds another 0.4 ms to that conversation, and hardly anything to a short request.
- Translating from Anthropic's format costs no more than passing a request on in the same one.
- A streamed event arrives about 0.1 ms later.
- A budget adds less than 0.1 ms. What was spent is written to a file in the background, and requests that end together
  share a write.

## Results

The version after 0.3.1, on 31 December 2026, on an Apple M1 Pro with 8 cores and macOS. The provider, the gateway and
the program that sends the requests share the machine. The 99th percentiles change most from one run to the next.

### A short request, one at a time

| Route | Median | 99th percentile | Added to the median |
|---|---:|---:|---:|
| Straight to the provider | 0.05 ms | 0.13 ms | - |
| Gateway, same format | 0.13 ms | 0.27 ms | 0.07 ms |
| Gateway, from Anthropic's format | 0.13 ms | 0.27 ms | 0.07 ms |
| Gateway, with a key and redaction | 0.14 ms | 0.27 ms | 0.08 ms |
| Gateway, with a budget too | 0.14 ms | 0.29 ms | 0.09 ms |

### A conversation of 104 kB, one at a time

| Route | Median | 99th percentile | Added to the median |
|---|---:|---:|---:|
| Straight to the provider | 0.24 ms | 0.36 ms | - |
| Gateway, same format | 0.58 ms | 0.81 ms | 0.35 ms |
| Gateway, from Anthropic's format | 0.58 ms | 0.81 ms | 0.34 ms |
| Gateway, with a key and redaction | 1.01 ms | 1.27 ms | 0.77 ms |
| Gateway, with a budget too | 1.03 ms | 1.34 ms | 0.79 ms |

### Short requests, 256 at once, to a provider that takes 20 ms

| Route | Requests per second | Median | 99th percentile |
|---|---:|---:|---:|
| Straight to the provider | 11565 | 21.92 ms | 24.25 ms |
| Gateway, same format | 11263 | 21.68 ms | 39.29 ms |
| Gateway, from Anthropic's format | 11581 | 21.93 ms | 24.72 ms |
| Gateway, with a key and redaction | 11626 | 21.75 ms | 24.75 ms |
| Gateway, with a budget too | 11629 | 21.70 ms | 25.40 ms |

### The delay of each streamed event

| Route | Median | 99th percentile | Added to the median |
|---|---:|---:|---:|
| Straight to the provider | 0.38 ms | 4.25 ms | - |
| Gateway, same format | 0.53 ms | 4.14 ms | 0.15 ms |
| Gateway, from Anthropic's format | 0.42 ms | 4.71 ms | 0.05 ms |
| Gateway, with a key and redaction | 0.54 ms | 5.59 ms | 0.17 ms |
| Gateway, with a budget too | 0.55 ms | 5.18 ms | 0.17 ms |

## How it is measured

- The gateway is the released program, built with optimizations and run as a process of its own.
- One at a time, each route is asked in turn, 5,000 times, so that a change in the machine's speed touches all of them.
- With many at once, the provider waits 20 ms before it answers. 256 requests that take 20 ms can be at most 12,800 a
  second. The gateway keeps up with the program that sends them, so these rows do not show the most it can take.
- A stream has 50 events, 5 ms apart. Each holds the time it was sent.
- The row with a key also has a team, a list of models, a limit on requests, a context limit and redaction. The row with
  a budget has all of that, prices and a spend file. The cache is off, and so are traces.

The [code](../crates/lang-api-gateway/benches/overhead.rs) is one file. `cargo test` runs it with a few requests, to see
that it still works.

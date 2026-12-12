//! The harness of the hostile runs: a seeded generator, mutators over the
//! real fixtures, hand-written worst cases, and the runner that checks every
//! call for a panic, its time and the size of what it returned.

use std::fmt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// The longest one call may take. Generous on purpose: a debug build is ten
/// to fifty times slower than a release one, while a quadratic or stuck
/// parser on the largest worst case takes minutes.
pub const CALL_LIMIT: Duration = Duration::from_secs(2);

/// The longest all calls of one run may take together.
pub const RUN_LIMIT: Duration = Duration::from_secs(20);

/// Size of the long worst cases: one line with no newline, a fixture
/// repeated over and over.
pub const LONG: usize = 512 * 1024;

/// Tokens spliced into fixtures: bytes that end strings, lines and
/// containers, invalid UTF-8, and numbers just past every integer type.
pub const TOKENS: &[&[u8]] = &[
    b"\0",
    b"\xff",
    b"\xfe",
    b"\xc3",
    b"\xe2\x82",
    b"\xef\xbb\xbf",
    b"\r",
    b"\r\n",
    b"\n\n\n\n",
    b"\t",
    b" ",
    b"\"",
    b"'",
    b"{",
    b"}",
    b"[",
    b"]",
    b"(",
    b")",
    b"\\",
    b"/",
    b":",
    b",",
    b"=",
    b"%",
    b"@@",
    b"18446744073709551616",
    b"-9223372036854775809",
    b"99999999999999999999999999",
    b"4294967296",
    b"65536",
    b"1e999",
    b"-1e999",
    b"NaN",
    b"inf",
    b"-0",
    b"-1",
];

/// The numbers of [`TOKENS`], for mutations that replace a number.
const NUMBERS: &[&[u8]] = &[
    b"18446744073709551616",
    b"18446744073709551615",
    b"-9223372036854775809",
    b"9223372036854775807",
    b"99999999999999999999999999",
    b"4294967296",
    b"4294967295",
    b"2147483647",
    b"65536",
    b"65535",
    b"1e999",
    b"NaN",
    b"-0",
    b"-1",
    b"0",
];

/// A xorshift64* generator (Marsaglia 2003, Vigna 2016): fixed seeds give
/// the same inputs on every run and machine.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        // Xorshift never leaves zero.
        Rng(seed | 1)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    /// A number in `0..n`, or 0 when `n` is 0.
    pub fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next_u64() % n as u64) as usize
        }
    }

    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

/// `base` with one to four random edits: a bit flip, an inserted or
/// overwritten byte, a deleted range, a range repeated up to eight times, a
/// cut, a spliced token, or a number replaced by one past its type.
pub fn mutate(rng: &mut Rng, base: &[u8]) -> Vec<u8> {
    let mut out = base.to_vec();
    for _ in 0..=rng.below(4) {
        let at = rng.below(out.len() + 1);
        match rng.below(8) {
            0 if at < out.len() => out[at] ^= 1 << rng.below(8),
            1 => out.insert(at, rng.next_u64() as u8),
            2 => {
                let end = (at + 1 + rng.below(16)).min(out.len());
                out.drain(at..end);
            }
            3 => {
                let end = (at + 1 + rng.below(64)).min(out.len());
                let piece = out[at..end].to_vec();
                for _ in 0..=rng.below(8) {
                    out.splice(end..end, piece.iter().copied());
                }
            }
            4 => out.truncate(at),
            5 => {
                let token = rng.pick(TOKENS);
                out.splice(at..at, token.iter().copied());
            }
            6 => {
                let digits = out[at..].iter().take_while(|b| b.is_ascii_digit()).count();
                let number = rng.pick(NUMBERS);
                out.splice(at..at + digits, number.iter().copied());
            }
            _ if at < out.len() => out[at] = rng.next_u64() as u8,
            _ => out.push(rng.next_u64() as u8),
        }
    }
    out
}

/// The inputs of one run: mutants first, then worst cases.
pub struct Inputs {
    pub seed: u64,
    pub mutants: usize,
    pub all: Vec<Vec<u8>>,
}

impl Inputs {
    /// `mutants` mutants of `fixtures`, taken in turn, then the worst cases
    /// of [`worst_cases`].
    pub fn new(seed: u64, fixtures: &[&[u8]], mutants: usize) -> Inputs {
        let mut rng = Rng::new(seed);
        let mut all: Vec<Vec<u8>> = (0..mutants)
            .map(|n| mutate(&mut rng, fixtures[n % fixtures.len()]))
            .collect();
        all.extend(worst_cases(fixtures));
        Inputs { seed, mutants, all }
    }

    /// Adds inputs written for one parser, counted as worst cases.
    pub fn with(mut self, extra: impl IntoIterator<Item = Vec<u8>>) -> Inputs {
        self.all.extend(extra);
        self
    }
}

/// Worst cases of any text parser, then ones made from the first fixture:
/// with a BOM, with CRLF or lone CR line ends, cut in half, every number
/// replaced by one past `u64`, `i64` or any integer or by `u32::MAX`,
/// repeated to [`LONG`], and all fixtures joined.
pub fn worst_cases(fixtures: &[&[u8]]) -> Vec<Vec<u8>> {
    let mut cases = vec![
        Vec::new(),
        b"\0".to_vec(),
        b"\xef\xbb\xbf".to_vec(),
        vec![b'a'; LONG],
        vec![b'\n'; 100_000],
        vec![b'\r'; 100_000],
        b"\r\n\n\r".repeat(25_000),
        vec![0; 64 * 1024],
        vec![0xff; 64 * 1024],
        b"\xff\xfe\xc3\x28\xe2\x82\xa1\xf0\x90".repeat(8_000),
        b"[".repeat(100_000),
        b"{".repeat(100_000),
        b"{\"a\":".repeat(50_000),
        b"\"".repeat(100_000),
        b"\\".repeat(100_000),
        b"1 ".repeat(100_000),
        b"a=b ".repeat(50_000),
        b"a:".repeat(100_000),
        b"18446744073709551616 -9223372036854775809 99999999999999999999 \
          1e999 NaN -0 inf 4294967296\n"
            .repeat(2_000),
    ];
    let first = fixtures[0];
    let mut bom = b"\xef\xbb\xbf".to_vec();
    bom.extend_from_slice(first);
    cases.push(bom);
    cases.push(replace(first, b"\n", b"\r\n"));
    cases.push(replace(first, b"\n", b"\r"));
    cases.push(first[..first.len() / 2].to_vec());
    for number in [
        &b"18446744073709551616"[..],
        b"-9223372036854775809",
        b"99999999999999999999999999",
        b"4294967295",
    ] {
        cases.push(replace_numbers(first, number));
    }
    if !first.is_empty() {
        cases.push(first.repeat(LONG / first.len() + 1));
    }
    cases.push(fixtures.concat());
    cases
}

fn replace(text: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        if rest.starts_with(from) {
            out.extend_from_slice(to);
            rest = &rest[from.len()..];
        } else {
            out.push(rest[0]);
            rest = &rest[1..];
        }
    }
    out
}

fn replace_numbers(text: &[u8], number: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() * 2);
    let mut in_number = false;
    for byte in text {
        if byte.is_ascii_digit() {
            if !in_number {
                out.extend_from_slice(number);
            }
            in_number = true;
        } else {
            out.push(*byte);
            in_number = false;
        }
    }
    out
}

/// A fixture of `tests/fixtures`, by its path below that folder.
pub fn fixture(path: &str) -> Vec<u8> {
    let full = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(path);
    std::fs::read(&full).unwrap_or_else(|error| panic!("{}: {error}", full.display()))
}

/// The input as text, as a reader that decodes lossily would see it.
pub fn text(input: &[u8]) -> String {
    String::from_utf8_lossy(input).into_owned()
}

/// `input` cut into pieces of 0 to 4096 bytes, as reads of a pipe come.
pub fn chunks<'a>(rng: &mut Rng, input: &'a [u8]) -> Vec<&'a [u8]> {
    let mut pieces = Vec::new();
    let mut rest = input;
    while !rest.is_empty() {
        let size = match rng.below(4) {
            0 => rng.below(8),
            1 => rng.below(4097),
            _ => rng.below(512),
        };
        let (piece, tail) = rest.split_at(size.min(rest.len()));
        pieces.push(piece);
        rest = tail;
    }
    pieces
}

/// The length of `value`'s `Debug` text, counted without building it.
pub fn debug_len(value: &impl fmt::Debug) -> usize {
    struct Count(usize);
    impl fmt::Write for Count {
        fn write_str(&mut self, text: &str) -> fmt::Result {
            self.0 += text.len();
            Ok(())
        }
    }
    let mut count = Count(0);
    fmt::write(&mut count, format_args!("{value:?}")).unwrap_or_default();
    count.0
}

/// The default output bound: the `Debug` text of what a parser returns is
/// at most 16 bytes per input byte plus 64 KiB. Debug escapes a control
/// character in up to six bytes, prints a byte of a `Vec<u8>` as up to five,
/// and a parser may keep a field twice (raw and parsed); anything more grows
/// faster than the input.
pub fn linear(input: &[u8]) -> usize {
    16 * input.len() + 64 * 1024
}

/// The bound of a parser that makes one record per line: [`linear`] plus
/// 1 KiB per line, the fixed `Debug` cost of a record (labels, position,
/// time) that even an empty line has.
pub fn per_line(input: &[u8]) -> usize {
    let lines = input.iter().filter(|byte| **byte == b'\n').count() + 1;
    linear(input) + 1024 * lines
}

/// Calls `call` on every input and asserts, for each, that it returns
/// without a panic, within [`CALL_LIMIT`], with a measure of its output at
/// most `bound(input)`; then that the run took at most
/// [`RUN_LIMIT`]. Prints one record line.
pub fn run(
    name: &str,
    inputs: &Inputs,
    bound: impl Fn(&[u8]) -> usize,
    mut call: impl FnMut(&[u8]) -> usize,
) {
    let started = Instant::now();
    let mut slowest = Duration::ZERO;
    let mut largest = 0;
    for (index, input) in inputs.all.iter().enumerate() {
        let what = || {
            let kind = if index < inputs.mutants {
                "mutant"
            } else {
                "worst case"
            };
            let head = text(&input[..input.len().min(48)]);
            format!(
                "hostile {name}: input {index} ({kind} of seed {:#x}, {} bytes, \
                 starting {head:?})",
                inputs.seed,
                input.len()
            )
        };
        let at = Instant::now();
        let size = match catch_unwind(AssertUnwindSafe(|| call(input))) {
            Ok(size) => size,
            Err(payload) => {
                let message = payload
                    .downcast_ref::<&str>()
                    .map(|text| text.to_string())
                    .or_else(|| payload.downcast_ref::<String>().cloned())
                    .unwrap_or_default();
                panic!("{} panicked: {message}", what());
            }
        };
        let took = at.elapsed();
        assert!(took <= CALL_LIMIT, "{} took {took:?}", what());
        let max = bound(input);
        assert!(size <= max, "{} gave {size} B, over {max} B", what());
        slowest = slowest.max(took);
        largest = largest.max(size);
    }
    let total = started.elapsed();
    assert!(total <= RUN_LIMIT, "hostile {name}: the run took {total:?}");
    eprintln!(
        "hostile {name}: seed {:#x}, {} inputs ({} mutants + {} worst cases), \
         slowest {} ms, largest output {largest} B",
        inputs.seed,
        inputs.all.len(),
        inputs.mutants,
        inputs.all.len() - inputs.mutants,
        slowest.as_millis()
    );
}

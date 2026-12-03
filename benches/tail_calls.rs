//! Benchmarks for tail calls in `SimpleRuntime` (ADR 031).
//!
//! Each benchmark compares a tail recursive `fib` with the same depth of calls. Run them
//! before and after the tail call change to see its cost or gain per call. The naive `fib`
//! has no tail calls, so it shows if the change makes other calls slower.
//!
//! Run with `cargo bench --bench tail_calls`.

use criterion::criterion_group;
use criterion::criterion_main;
use criterion::BenchmarkId;
use criterion::Criterion;
use flt::runtime::Runtime;
use flt::runtime::SimpleRuntime;
use std::hint::black_box;

/// Depths of the tail recursion. Before ADR 031, `SimpleRuntime` overflowed the stack at a
/// depth of approximately 1000 to 1200, so only the depths up to 1000 compare with the
/// results from before that change.
const DEPTHS: [u32; 4] = [10, 100, 1000, 10_000];

const DEFINITIONS: &str = "
def fib(n: Integer, a: Integer = 0, b: Integer = 1) -> Integer
  if n == 0 { a } else { fib(n - 1, a: b, b: a + b) }
end

def is_even(n: Integer) -> Boolean
  if n == 0 { true } else { is_odd(n - 1) }
end

def is_odd(n: Integer) -> Boolean
  if n == 0 { false } else { is_even(n - 1) }
end

def naive_fib(0) -> Integer
  0
end

def naive_fib(1) -> Integer
  1
end

def naive_fib(n: Integer) -> Integer
  naive_fib(n - 1) + naive_fib(n - 2)
end
";

/// Returns a runtime that has evaluated `DEFINITIONS`.
fn runtime() -> SimpleRuntime {
    let mut runtime = SimpleRuntime::default();
    if let Err(error) = runtime.eval(DEFINITIONS) {
        panic!("cannot evaluate the benchmark definitions: {error}");
    }
    runtime
}

/// Evaluates `source` and fails the benchmark on an error.
fn eval(runtime: &mut SimpleRuntime, source: &str) {
    match runtime.eval(black_box(source)) {
        Ok(value) => {
            black_box(value);
        }
        Err(error) => panic!("cannot evaluate {source}: {error}"),
    }
}

fn tail_calls(c: &mut Criterion) {
    let mut runtime = runtime();
    let mut group = c.benchmark_group("tail_calls");

    // A function that calls itself in tail position
    for depth in DEPTHS {
        let source = format!("fib({depth})");
        group.bench_with_input(BenchmarkId::new("fib", depth), &source, |b, source| {
            b.iter(|| eval(&mut runtime, source))
        });
    }

    // Two functions that call each other in tail position
    for depth in DEPTHS {
        let source = format!("is_even({depth})");
        group.bench_with_input(BenchmarkId::new("is_even", depth), &source, |b, source| {
            b.iter(|| eval(&mut runtime, source))
        });
    }

    // No tail calls: `+` uses the result of each call
    group.bench_function("naive_fib/15", |b| {
        b.iter(|| eval(&mut runtime, "naive_fib(15)"))
    });

    group.finish();
}

criterion_group!(benches, tail_calls);
criterion_main!(benches);

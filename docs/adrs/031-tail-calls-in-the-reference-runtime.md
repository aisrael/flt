# ADR 031: Tail Calls in the Reference Runtime

- **Date:** 2026-11-28
- **Scope:** Runtime
- **Status:** Proposed

## Context

flt has no loop statement. A function that repeats work calls itself ([ADR 019](019-def-function-declarations.md)). This is the usual way to write a loop in a functional language:

```flt
def fib(n: Integer, a: Integer = 0, b: Integer = 1) -> Integer
  if n == 0 { a } else { fib(n - 1, a: b, b: a + b) }
end

fib(90)        # 2880067194370816120
```

`SimpleRuntime` evaluates each call with recursive Rust calls. Each flt call uses approximately eight Rust stack frames. In the `flt` command, at a depth of approximately 1000 to 1200 calls, the Rust stack overflows, and the process stops. The host gets no error that it can catch. Thus `fib(2000)` stops the host, although the function is correct and needs little memory.

In `fib`, the recursive call is the last thing that the call does. The caller does nothing with the result, except to give it as its own value. Such a call is a **tail call**. A runtime does not have to keep the caller while a tail call runs. Many functional languages, such as Scheme, Elixir and Erlang, use this to run loops in constant space.

The spec leaves this to the runtime ([`spec.md`](../spec.md)). This ADR says what `SimpleRuntime` does.

## Decisions

### 1. Tail position

An expression is in **tail position** if its value becomes the value of the call without more work. In the body of a function declared with `def`:

- The last statement of the body is in tail position.
- If an `if` is in tail position, each of its arms is in tail position. This includes each `elsif` arm and the `else` arm. The condition is not in tail position.
- If a block is in tail position, its last statement is in tail position.
- If a parenthesized expression is in tail position, the expression in the parentheses is in tail position.
- If `return expr` is the last statement of the body, or the last statement of a block in tail position, `expr` is in tail position.
- If a pipe `x |> f(…)` or `x |> f` is in tail position, the call to `f` is in tail position. `x` is not in tail position.

All other expressions are not in tail position. These are some examples:

```flt
def count(n: Integer, acc: Integer = 0) -> Integer
  if n == 0 { acc } else { count(n - 1, acc: acc + 1) }   # tail call
end

def fact(n: Integer) -> Integer
  if n == 0 { 1 } else { n * fact(n - 1) }                 # not a tail call: * uses the result
end

def countdown(n: Integer) -> Integer
  let m = n - 1                                            # not in tail position
  if m <= 0 { 0 } else { countdown(m) }                    # tail call
end
```

A **tail call** is a call in tail position.

### 2. A tail call does not keep the caller

When `SimpleRuntime` evaluates a tail call to a function declared in flt, it does these steps:

1. It evaluates the arguments in the scope of the caller. It looks up the function as for any call.
2. It closes the scope of the caller, and the scope of each block around the tail call.
3. It calls the function in place of the caller.

Thus a chain of tail calls uses constant space on the Rust stack and in the scopes of the runtime. This applies to a function that calls itself, and to functions that call each other:

```flt
def is_even(n: Integer) -> Boolean
  if n == 0 { true } else { is_odd(n - 1) }
end

def is_odd(n: Integer) -> Boolean
  if n == 0 { false } else { is_even(n - 1) }
end

fib(100_000)        # a large Integer, with no stack overflow
is_even(100_000)    # true
```

A tail call to a native function is a usual call. A native function does not evaluate flt code through the runtime, so it does not add to the depth of the flt calls.

### 3. Tail calls do not change values, errors or warnings

A tail call gives the same value as the same call without this decision. It raises the same errors, in the same order, and gives the same warnings:

- The runtime evaluates the arguments in the same order: positional arguments from left to right, then keyword values from left to right.
- The runtime checks that it can call the function in the context of the caller. Thus a tail call from the body of a `const` function to a function that is not `const` raises a `NonConstFunctionCall` error ([ADR 029](029-const-functions-in-the-reference-runtime.md)).
- Each call in a chain still checks its result against its return type, from the last call to the first. A `ReturnTypeMismatch` error names the same function as without this decision. A `-> Number` result still changes an `Integer` to a `Number` ([ADR 017](017-integers.md)):

```flt
def half(n: Integer) -> Integer
  n / 2
end

def outer(n: Integer) -> Number
  half(n)              # tail call; outer changes the Integer result to a Number
end

outer(3)               # 1.0
```

- If two checks next to each other in a chain have the same return type, the runtime keeps only the check of the inner call. A value that passes this check also passes the check of the outer call. A value that does not pass it fails at the inner call first, and the error names the inner function. Thus a function that calls itself, and functions with the same return type that call each other, use constant space for these checks.

### 4. Calls that are not tail calls do not change

A call that is not in tail position uses the Rust stack as before. Thus deep recursion that is not tail recursion, such as `fact(2000)` above, can still overflow the stack. A later change can add a limit to the depth of calls that raises a runtime error.

A `return expr` that is not the last statement, such as `return go(x)` inside an `if` that statements follow, is not in tail position. It gives the correct value, but it uses the Rust stack. A later change can extend tail position to this case.

## Consequences

- A loop written as tail recursion runs in constant space, for any number of repeats.
- Programs that worked before give the same values, errors and warnings.
- A host can run tail recursive flt code from users without the risk that it overflows the stack. Code that is not tail recursive still has this risk.
- The evaluator has a second path for the last statement of a body. Both paths must follow the same rules for scopes, `const` checks and return types. The tests must cover each tail position in decision 1.
- Another runtime can make a different choice. A program that depends on deep tail recursion can work in `SimpleRuntime` and fail in a runtime that does not do this.

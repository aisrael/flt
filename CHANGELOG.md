# Changelog

## Unreleased

### Features

- **Tail calls in constant space**: In `SimpleRuntime`, a call in tail position to a function declared in flt does not keep the caller. Thus tail recursion, such as `fib(n - 1, a: b, b: a + b)` as the last expression of `fib`, and functions that call each other in tail position, run in constant space. Before, approximately 1000 nested calls overflowed the Rust stack and stopped the process. Values, errors and warnings do not change. Calls that are not in tail position still use the stack ([ADR 031](https://github.com/aisrael/flt/blob/main/docs/adrs/031-tail-calls-in-the-reference-runtime.md)).

## v0.4.0

### Breaking Changes

- **A signed number is a literal**: `-1` now parses as `Literal(Integer(-1))`, `-1.5` as `Literal(Number(-1.5))` and `+1` as `Literal(Integer(1))`, where they were `UnaryExpr(Minus, Literal(Integer(1)))`, `UnaryExpr(Minus, Literal(Number(1.5)))` and `UnaryExpr(Plus, Literal(Integer(1)))`. Values are the same. A sign that does not touch a number, such as `-x`, `+x`, `-(1)`, `- 1` or `--1`, is still a unary expression. A host that matches on `UnaryExpr(Minus | Plus, Literal(…))` must also match the signed literal.
- **New variants for literal patterns**: `ParameterKind::Pattern(Literal)` and `Type::Literal(Literal)` are new, so an exhaustive `match` on `ParameterKind` or `Type` must handle them. A pattern is a `Parameter` with an empty name, made with `Parameter::pattern` ([ADR 030](https://github.com/aisrael/flt/blob/main/docs/adrs/030-pattern-matching.md)).
- **A default can only call `const` functions**: A default of a keyword parameter can call a `const` function. A call to another function raises `NonConstFunctionCall` and no longer `UndefinedFunction` ([ADR 029](https://github.com/aisrael/flt/blob/main/docs/adrs/029-const-functions-in-the-reference-runtime.md)).
- **`FunctionDefinition` and `FunctionType` have a `const` property**: A host that builds either with a struct literal must add the field. `typeof(typeof)` is now `const fn(Any) -> Type`, so a host that compares `typeof` output for `typeof` may need to update it.
- **A function body does not see global variables**: The body of a function declared with `def` sees only its parameters, its local bindings, global constants, global functions and type names. Reading a global variable raises `UnboundIdentifier`, and `x = …` with the name of a global variable declares a local. A default of a keyword parameter sees only global constants and type names. Pass a value as an argument, or declare a `const`. A host that gives context to functions with `set_variable` must use `declare_constant` ([ADR 027](https://github.com/aisrael/flt/blob/main/docs/adrs/027-function-visibility.md)).
- **`const` is a reserved keyword**: It is no longer a valid name. `Keyword::Const` and `Statement::Const` are new, so an exhaustive `match` on `Statement` must handle the new variant ([ADR 025](https://github.com/aisrael/flt/blob/main/docs/adrs/025-const-declarations.md)).
- **`remove_variable` is now `remove_binding`**: `Runtime::remove_variable` is renamed `Runtime::remove_binding`. It removes a variable or a constant ([ADR 026](https://github.com/aisrael/flt/blob/main/docs/adrs/026-const-in-the-reference-runtime.md)).

- **An `if` with its arm on the next line needs `end`**: `if c`, a line break and an arm used to be the compact form. A line break, a comment or a `;` after the condition now starts the expanded form, which ends with `end`, so `if c\n1 else 2` without `end` is a parse error. Write `if c 1 else 2` or `if c { 1 } else { 2 }`, or add `end`. `elsif` is now a reserved keyword, so it is no longer a valid name. `else`, `elsif` and `end` are never an argument of a call without parentheses, and neither is a comment: in `f # note` followed by a new line, the next line is not an argument of `f` ([ADR 022](https://github.com/aisrael/flt/blob/main/docs/adrs/022-expanded-if.md)).

- **Braces around an `if` arm make a block**: `if c { 1 }` now has an `Expr::Block` as its arm, not the expression inside the braces, so code that matches `Expr::IfExpr` sees `Block([Statement::Expr(…)])`. `if c {}` has an empty block as its arm, and gives `None`; it used to have an empty map. Write `if c ({})` for an empty map. In a call without parentheses, a `{` starts an argument only if it starts a map, so `f { 1 }` is the name `f` followed by a block, and `f { a: 1 }` still passes a map ([ADR 020](https://github.com/aisrael/flt/blob/main/docs/adrs/020-brace-blocks.md)).

- **Whitespace-form calls stay on one line**: In `f 1, 2` the arguments must be on the line of the name, so `n` alone on a line is no longer the start of a call that takes the next line. A `-` followed by a space is a subtraction, so `n - (a + b)` is no longer the call `n(-(a + b))`. `end` is never an argument.

- **Handlers read their arguments by name**: A native function's handler takes `&Arguments` instead of `&[Value]` (and `&Map`), and reads each argument by the name its signature gives it, converted to a Rust type: `args.get::<&str>("path")?`, `args.get::<usize>("n")?` or `args.native::<Date>("from")?`. The name is looked up in the overload that matched, whether the call passed it positionally or as a keyword. A variadic argument's values come from `args.rest()`, and the keywords from `args.keywords()` ([ADR 014](https://github.com/aisrael/flt/blob/main/docs/adrs/014-native-function-arguments.md)).
- **Errors name the closest overload**: When several overloads take a call's number of arguments and none matches, the error is the one for the overload that passes the most checks before one fails, so `head(plan: Plan, n: Number)` and `head(path: String, n: Number)` give `read("data.parquet") |> head("x")` the error `Argument n of head expects Number, found String`. When overloads first fail at the same keyword, one that accepts it with another type is closer than one that doesn't accept it. `No overload of … accepts (…)` is left for overloads that are equally close. Hosts that compare error messages may need to update them ([ADR 015](https://github.com/aisrael/flt/blob/main/docs/adrs/015-closest-overload-errors.md)).
- **One constructor**: `NativeFunction::new` takes every handler, with or without keywords. `NativeFunction::with_keywords` is gone, and `new` no longer panics on a definition that declares keywords.
- **Unions after `*` and `**` are bracketed**: A function type brackets a variadic or rest-keywords union, as it already did a union return type, so `fn(*(String | Symbol)) -> String` no longer reads as `fn(*String | Symbol)`. A union parameter or keyword is unchanged, e.g. `fn(String | Symbol) -> String`. Hosts that compare `typeof` output may need to update it.
- **`let` declares, `=` assigns**: `Statement::Let` holds a declaration's name, its optional type and its expression, and the new `Statement::Assign` holds an assignment, `x = e`, which now displays as written rather than as `let x = e`. `Runtime::set_variable` assigns, so it's checked against a variable's declared type, and `Runtime::remove_variable` removes the declared type too ([ADR 016](https://github.com/aisrael/flt/blob/main/docs/adrs/016-typed-let-bindings.md)).
- **Integer literals are `Integer`s**: A numeric literal without a `.` is an `Integer`, so `typeof(1)` is `Integer`, not `Number`. A literal with a `.` is a `Number`, and needs a digit after the `.`, so `42.`, which used to be the same as `42`, is now a parse error; write `42.0` ([ADR 017](https://github.com/aisrael/flt/blob/main/docs/adrs/017-integers.md)).
- **Integer division floors**: `/` on two integers gives an `Integer`, rounded toward negative infinity, so `7 / 2` is `3` and `-7 / 2` is `-4`. Make an operand a `Number`, e.g. `7.0 / 2`, to get `3.5`.
- **A whole `Number` prints with `.0`**: `4.0 / 2` prints `2.0`. `<>` and string interpolation convert numbers the same way.
- **`Number` converts an `Integer`**: A `Number` parameter, a `-> Number` result and a variable declared `Number` accept an `Integer` and convert it to a `Number`, so `let n: Number = 1` binds `1.0`. A handler for a `Number` argument always gets a `Value::Number`. A host function declared `-> Number` that returns a count now returns, and prints, `5.0`; declare it `-> Integer` instead.
- **`Value::from` makes integers**: `Value::from` turns a Rust `u64`, `i64` or `usize` into the new `Value::Integer(BigInt)`, so host code that matches `Value::Number(n)` misses them.
- **AST and parser API**: `Literal::Integer(BigInt)` is a new variant, made with `Literal::integer` or `Expr::literal_integer`, and `BinaryOp::FloorDiv` is `//`. `parse_number` returns a `Literal` instead of a `Numeric`. `Value` compares an `Integer` and a `Number` by value, so `Value::from(1u64) == Value::Number(1.into())`.
- **Overload ties go to the narrowest**: When several overloads of the same arity match a call, `SimpleRuntime` runs the narrowest, e.g. `f(i: Integer)` rather than `f(n: Number)` for `f(1)`, and `show(x: Number)` rather than `show(x: Any)` for `show(1.0)`. It runs the one declared first only if none is narrowest.
- **Handler errors**: A new kind of error, `Error::HandlerError`, for a handler using flt's API wrongly: `Handler Error: Function <name> has no argument <argument>` for reading a name the matching overload doesn't declare, and `Handler Error: Argument <argument> of <name> is variadic; read it with Arguments::rest` for reading a variadic argument as one value.

### New Features

- **`println`**: A new built-in function, `println(s: String)`, prints `s` and a new line to standard output, and evaluates to `None`. It is not `const`.
- **`flt <program>`**: `flt hello.flt` reads a file, parses it, runs it as an flt program, and exits. Unlike `flt -e`, it does not print the value of the last statement: use `println` to print. By convention the file ends in `.flt`, and a first line that starts with `#!` is a comment, so a script can start with a shebang. A file that `flt` cannot read, a parse error or an evaluation error goes to standard error, with exit status 1. `PROGRAM` and `-e` cannot be used together. `repl::run_file` is the library function behind it.
- **`flt -e`**: `flt -e '<program>'` evaluates a string as an flt program, prints the value of its last statement and exits, like `ruby -e`. A parse or evaluation error goes to standard error, with exit status 1. `repl::run_program` is the library function behind it.
- **Pattern matching in function parameters**: A positional parameter can be a literal, such as `def fib(0)`, and then accepts only that value. A pattern matches by type and by value, so `def foo(2)` accepts the `Integer` `2` and not the `Number` `2.0`. A pattern is the narrowest overload for its value, so `SimpleRuntime` runs it whatever the order of the `def`s. `typeof` shows it, e.g. `fn(0) -> Integer`, and a failed pattern raises `ArgumentTypeMismatch`, e.g. `Argument 1 of foo expects 0, found 1` ([ADR 030](https://github.com/aisrael/flt/blob/main/docs/adrs/030-pattern-matching.md)).
- **`const def`**: `const def name(…) … end` declares a function that is meant to be pure: the same arguments give the same result ([ADR 028](https://github.com/aisrael/flt/blob/main/docs/adrs/028-const-functions.md)). In `SimpleRuntime`, the body of a `const def` can _only_ call other `const` functions, and a call to another function raises `NonConstFunctionCall`. All overloads of a function are `const`, or none is, and a mix raises `ConstOverloadMismatch`. A host marks a native function with `FunctionDefinition::constant()`. The built-in `typeof` is `const` ([ADR 029](https://github.com/aisrael/flt/blob/main/docs/adrs/029-const-functions-in-the-reference-runtime.md)).
- **`const`**: `const NAME = expr` and `const NAME: Type = expr` declare a constant. `SimpleRuntime` raises the new `ConstantRebound` error if a program rebinds a constant in the same scope, and gives the new `ConstantHidden` warning if a `let` or `const` in an inner scope hides one, and a host can declare one with the new `Runtime::declare_constant` ([ADR 025](https://github.com/aisrael/flt/blob/main/docs/adrs/025-const-declarations.md), [ADR 026](https://github.com/aisrael/flt/blob/main/docs/adrs/026-const-in-the-reference-runtime.md)).
- **A warning for statements after a `return`**: `SimpleRuntime` warns, once, when it runs a `def` whose body has a statement after a `return` in the same list of statements (the body, a brace block or an arm of an `if`). `Warning::UnreachableCode` is the new warning, `SimpleRuntime::take_warnings` reads and clears the warnings, `FltRepl::new()` and the `flt` command print them to standard error as `Warning: …`, and `FltRepl::with_warnings` does so for a REPL built with `with_runtime`. The `Runtime` trait does not change ([ADR 024](https://github.com/aisrael/flt/blob/main/docs/adrs/024-unreachable-code-warning.md)).
- **`return`**: `return expr` stops the call of the enclosing function and gives `expr`; `return` alone gives `None`. A `return` as the last statement is optional. The value is checked against the return type like the value of the last statement. A `return` outside a `def` body is a parse error. `Statement::Return(Option<Expr>)` is the new AST node, and `ReturnOutsideFunction` is a new `RuntimeError` variant for a host that runs a `return` with no call active ([ADR 023](https://github.com/aisrael/flt/blob/main/docs/adrs/023-return-statement.md)).
- **The expanded `if` and `elsif`**: `if c`, statements, `else`, statements and `end` is an `if` with statements in each arm, and gives the same AST as `if c { … } else { … }`. `;` also starts it, so `if x; a; else b; end` is valid on one line. `elsif` adds conditions to either form, as sugar for an `else` arm that holds a nested `if`, and one `end` closes the chain. `Keyword::Elsif` is a new keyword ([ADR 022](https://github.com/aisrael/flt/blob/main/docs/adrs/022-expanded-if.md)).
- **Brace blocks and block scopes**: `{ let a = 1; a * 2 }` is an expression that holds statements, separated by a line break or a `;`, and gives its last statement. `{ a: 1 }` is still a map, and `{}` is an empty map except as an arm of an `if`. In `SimpleRuntime`, each block has a scope of its own: a `let` in it is gone when the block ends, a lookup goes from the innermost block outward, and `x = v` changes the nearest binding. A called function does not see the blocks of its caller. `Expr::Block(Vec<Statement>)` is the new AST node ([ADR 020](https://github.com/aisrael/flt/blob/main/docs/adrs/020-brace-blocks.md), [ADR 021](https://github.com/aisrael/flt/blob/main/docs/adrs/021-block-scopes.md)).
- **Declaring functions with `def`**: flt source can declare a function, `def name(n: Integer, *rest: Any, k: Symbol = :a, **opts: Any) -> Integer … end`, with positional, variadic, keyword and rest keywords parameters, in that order. Every parameter has a type, a call has its own scope, and a second `def` of a name adds an overload. A `def` is allowed only at the top level, not in a block or in a function body (`DefNotAtTopLevel`). `Statement::Def(FunctionDeclaration)` is the new AST node; `def` and `end` are reserved keywords; a `FunctionSignature` has an `implementation` (`FunctionImplementation::Native` or `FunctionImplementation::Declared`); and `NameAlreadyBound`, `DuplicateOverload`, `DefNotAtTopLevel` and `DeclaredInFlt` are new `RuntimeError` variants ([ADR 019](https://github.com/aisrael/flt/blob/main/docs/adrs/019-def-function-declarations.md)).
- **Typed `let` bindings**: `let n: Number = 1` declares `n` with a type, which its value must be of, and which later assignments, `n = …`, must keep to until `n` is declared again with `let`. A type is a built-in or native type name, a union such as `String | None`, or a type in parentheses. New errors: `Variable <name> expects <type>, found <type>` and `Unknown type: <name>` ([ADR 016](https://github.com/aisrael/flt/blob/main/docs/adrs/016-typed-let-bindings.md)).
- **`Integer`**: A built-in type of arbitrary-precision whole numbers. Arithmetic on two integers gives an `Integer`, and on an `Integer` and a `Number` a `Number`. An `Integer` and a `Number` compare by value, so `1 == 1.0` and `[1] == [1.0]` are `true`. `Integer` doesn't accept a `Number`, so `let i: Integer = 1.0` raises `Variable i expects Integer, found Number`. Hosts declare it with `Type::integer()` and `Argument::integer`, and read it with `args.get` as a Rust integer or as a `BigInt`. flt re-exports `BigInt` and `BigDecimal` ([ADR 017](https://github.com/aisrael/flt/blob/main/docs/adrs/017-integers.md)).
- **`//`, integer floor division**: `7 // 2` is `3`, and `-7 // 2` is `-4`. `//` takes only integers, and raises `Invalid Operand Type` for a `Number`, e.g. `7.5 // 2`.

## v0.3.0

### Breaking Changes

- **Function calls are type-checked**: Every call checks its positional arguments, variadic values and keyword values against the declared types, and the function's result against its return type, so `pad(1, 2)` raises `Argument s of pad expects String, found Number` before `pad` runs. `Any` accepts every value, so functions declared with `Any` behave as before. Hosts need declared types that match what their handlers accept and return. New errors: `Argument … expects …`, `Keyword argument … expects …`, `No overload of … accepts (…)` and `Function … returned …, expected …` ([ADR 013](https://github.com/aisrael/flt/blob/main/docs/adrs/013-type-checked-function-calls.md)).
- **Overloads are picked by arity, types and keywords**: Overloads are tried by arity, longest first, and the first whose types and keywords match is called, so declaration order no longer decides which one runs. Among matching overloads of the same arity, `SimpleRuntime` calls the one declared first.
- **One error for the wrong number of arguments**: `RuntimeError::ArgumentCountMismatch`'s `expected` is an `ArgumentCounts`, listing every count the function's overloads take, e.g. `Function f expected 1 or at least 3 argument(s), found 2`, and `RuntimeError::TooFewArguments` is gone. A function with one signature prints the same messages as before.
- **`FunctionDefinition::resolve` takes the call's values and keywords** instead of a count, and `FunctionDefinition::keyword` panics on a default of the wrong type.
- **Variadic parameters print as `*T`**: Function types show a variadic parameter as `*T` instead of `...T`, matching `**T` for rest keywords, so `typeof(sprintf)` prints `fn(String, *Any) -> String` ([ADR 012](https://github.com/aisrael/flt/blob/main/docs/adrs/012-variadic-notation.md)).

### New Features

- **`flt::ast::KeywordArgs`**: The type of `FunctionCall.keyword_args` has a name, so a host can write it in its own signatures, e.g. `fn select_items(keywords: &KeywordArgs)`, without depending on `indexmap` itself. It's an alias for `IndexMap<String, Expr>`, so code that already writes that type keeps compiling.

## v0.2.0

### Breaking Changes

- **`None` replaces `Unit`**: An `if` without `else` whose condition is `false` evaluates to `None` instead of `()`. `Unit` and `()` are gone.
- **Operator precedence**: Comparisons bind looser than arithmetic, so `1 + 2 == 3` is `true`. `|>` binds tighter than comparisons and logical operators, as in Elixir, so `x |> f == 3` means `(x |> f) == 3`.
- **Bindings can't shadow types, functions or keywords**: `let if = 1` is a parse error, and `let Number = 1` or `let typeof = 1` raises `Cannot bind <name>: …`. The same names are refused when a host binds variables or registers functions.
- **Built-ins are ordinary functions**: `typeof` is a native function like any other, rather than a special case, so hosts look it up the way they look up their own functions.
- **The `Runtime` trait is the host API**: A host works with any runtime through `flt::runtime::Runtime`, so it needs `use flt::runtime::Runtime` to register functions and native types or to read and bind variables. `runtime.eval` takes flt source, e.g. `runtime.eval("1 + 2")`, and what was `eval(&statement)` is `eval_statement`. Registering a function or native type returns a `Result`: a name that's already in use is a `Cannot register …` error rather than a panic. `SimpleRuntime.global_scope` is no longer public.
- **Map keys are symbols**: `{b: 1}` has the key `:b`, and a quoted key `{"c d": 1}` the quoted symbol `:"c d"`, so `{b: 1} == {"b": 1}`. Keyword arguments get symbol keys too, and `m.b` reads `:b`. Maps print keys as they'd be written, e.g. `{b: 1, "c d": 2}`. `Value::Map` holds a `flt::runtime::Map` keyed by `MapKey`. Symbols print quoted when their name isn't a bare name, e.g. `:"hello world"`.
- **Maps keep insertion order**: In `SimpleRuntime`, maps keep insertion order, and print in insertion order instead of sorted, e.g. `{b: 1, a: 2}` prints `{b: 1, a: 2}`. Equality still ignores order.
- **Keyword arguments aren't a trailing map**: A function gets a call's keyword arguments by name, separately from its positional arguments, instead of as one map at the end. A keyword the function doesn't declare raises `Function <name> got an unexpected keyword argument: <key>`, and a repeated keyword, as in `f(n: 1, n: 2)`, doesn't parse: `Duplicate keyword argument n in the call to f`. `Expr::FunctionCall` holds a `FunctionCall`, with keyword arguments in `keyword_args` instead of a trailing `MapLiteral`. `FunctionSignature` and `FunctionType` gain public fields.
- **Variadic arguments**: `Argument` and `FunctionType` gain a public `variadic` field, so hosts that build them with struct literals break.
- **Parser errors**: The parsers in `flt::parser` fail with `flt::parser::ParseError`, which can say what's wrong in flt's terms, instead of nom's `nom::error::Error`.

### New Features

#### Language

- **Types as values**: A type name evaluates to that type, so `typeof(1) == Number` is `true` and `typeof(Number)` is `Type`.
- **`None` is its own type**: `typeof(None)` is `None`, and the `None` value equals the `None` type.
- **Union types**: A value can have type `A | B`, e.g. an `if` without `else` has type `T | None`. Unions are kept simple: `Number | Number` is `Number`. They can't be written in flt source yet.
- **Functions as values**: A function's name evaluates to a function value of type `fn(...) -> R`, which can be bound to another name and called through it, e.g. `let t = typeof; t(1)`. `Any` stands for any value in a signature, so `typeof` has type `fn(Any) -> Type`.
- **Pipe operator**: `x |> f(a)` evaluates as `f(x, a)`, and `x |> f` as `f(x)`, so `read("x") |> filter("a > 1") |> count()` reads left to right.
- **REPL**: `/inspect` shows a function's type, and `/unset` explains why a type or function can't be unset.

#### Embedding flt

- **Native functions**: A host registers Rust functions with the runtime, with signatures such as `fn(String) -> Number`, and flt source calls and pipes into them like any function.
- **Native types and values**: A host can make its own Rust types available to flt, e.g. a date or a lazy query plan. flt source can pass these values between native functions, print them, compare them with `==` and `!=`, and get their type (`typeof(d) == Date`), but only the host creates them or looks inside them. Function types can name them, e.g. `fn(Date, Date) -> Number`.
- **Host errors**: A native function can fail with the host's own error, which is shown exactly as the host writes it.
- **Variadic arguments**: `Argument::variadic` lets a native function take any number of trailing positional arguments. Function types show them as `...T`, e.g. `fn(String, ...Any) -> String`, and a call with too few raises `Function <name> expected at least <minimum> argument(s), found <found>`.
- **Keyword arguments**: A native function declares optional keyword arguments with defaults (`FunctionDefinition::keyword`), or accepts any keywords (`rest_keywords`), and its handler gets them as a map (`NativeFunction::with_keywords`). Function types show them, e.g. `fn(String, greeting: String) -> String`.
- **Evaluating source**: `runtime.eval` parses and runs flt source, with several statements separated by newlines or `;`, and returns the last value. A syntax error runs nothing. `flt::parser::parse_statements` parses such source without running it.
- **REPL on the host's runtime**: `FltRepl::with_runtime` runs flt's REPL on a runtime the host has set up, with its functions and native types.
- **Numbers to and from Rust**: A host reads number arguments as Rust integers or floats, with clear errors such as `Expected Number, found String` or `Cannot convert -1 to u32`, and returns Rust integers as flt numbers.
- **Ordered maps**: A native function sees a map's entries in source order. Hosts build maps with `flt::runtime::Map`, with symbol or string keys (`MapKey`).

#### Docs

- A one-page language spec (`docs/spec.md`), a guide to native functions, types and values (`docs/native-functions-and-values.md`), a guide to the `Runtime` trait (`docs/runtime-and-limitations.md`), and ADRs 001 to 011.

### Fixes

- **Printed symbols keep their `:`**: An expression with a symbol prints as flt source again, so `select(:id, :"full name")` prints as written instead of `select(id, full name)`.

## v0.1.2

- **REPL commands**: `/parse`, `/unset`, `/inspect` (alias `/i`), `/quit`, and `/help`.
- **REPL refactor**: Generic `Repl<H: ReplHandler>` with flt-specific logic in `FltRepl`, and a `SlashCommands` registry.
- **Custom prompts**: `ReplHandler::prompt()` lets handlers vary the prompt.
- **Configurable history**: `Repl::new` takes an optional history path (`None` disables history); `default_history_path()` is now public.
- **Env vars**: `FLT_HISTORY_PATH` overrides the history file location; `FLT_NO_HISTORY` disables history.
- **Dev**: Tracked pre-commit hook (`.githooks/pre-commit`) runs `cargo fmt --check` and `cargo clippy`.

## v0.1.1

### Highlights

- **Dot-access syntax for maps**: `u.foo` reads a field off a map value, supported at every expression precedence level (including unary and `if` conditions), with a runtime error for missing fields or non-map operands.
- **`typeof` builtin**: Runtime type introspection for values.

### Improvements

- **Fix**: Map literals (`{ key: value }`) now evaluate to `Value::Map` instead of erroring.
- **Fix**: Array literals (`[ expr, ... ]`) now evaluate to `Value::Array` instead of erroring.

## v0.1.0

- **REPL**: Interactive read-eval-print loop and `flt version` CLI.
- **Literals**: Numbers (arbitrary precision), strings, booleans, and symbols (`:foo`, `:"quoted"`).
- **Expressions**: Identifiers, unary (`!`, `+`, `-`), binary (arithmetic, logical, bitwise, pipe `|>`, string concat `<>`), function calls with optional key-value arguments, parenthesized expressions, map literals `{ key: value }`, and array literals `[ expr, ... ]`.
- **String interpolation**: `"Hello, {expr}!"` with arbitrary expressions inside `{}`.
- **Conditionals**: `if <cond> { <then> } else { <else> }` (block branches) and `if <cond> <then_expr> else <else_expr>` (expression branches). The `else` branch is optional.
- **Assignment / Keywords**: `let x = expr;` and `x = expr;` (semicolon/newline handling is parser-dependent) plus core keywords like `let`, `if`, and `else`.
- **Comments**: Line comments from `#` to end of line.
- **Evaluation**: Literals, unary and binary operators (arithmetic, logical, string concat), parenthesized expressions, and `if` expressions. Function calls and map/array literals are not yet evaluated (runtime error if reached).

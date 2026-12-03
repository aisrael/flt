Feature: Tail calls

  The reference runtime evaluates a call in tail position to a function declared
  in flt without keeping the caller. Thus tail recursion runs in constant space.
  Tail calls do not change values, errors or warnings.
  See docs/runtime.md#tail-calls and
  docs/adrs/031-tail-calls-in-the-reference-runtime.md.

  The scenarios with the deep_recursion tag recurse much deeper than the Rust
  stack allows without tail calls. Without tail calls, they stop the test process.

  Scenario: A tail recursive fib
    Given the multiline input
      """
      def fib(n: Integer, a: Integer = 0, b: Integer = 1) -> Integer
        if n == 0 { a } else { fib(n - 1, a: b, b: a + b) }
      end
      [fib(0), fib(1), fib(10), fib(90)]
      """
    When I evaluate the input
    Then the result should be "[0, 1, 55, 2880067194370816120]"

  @deep_recursion
  Scenario: A deep tail recursive fib does not overflow the stack
    Given the multiline input
      """
      def fib(n: Integer, a: Integer = 0, b: Integer = 1) -> Integer
        if n == 0 { a } else { fib(n - 1, a: b, b: a + b) }
      end
      fib(10_000) > fib(9_999)
      """
    When I evaluate the input
    Then the result should be "true"

  @deep_recursion
  Scenario: A deep tail recursive count
    Given the multiline input
      """
      def count(n: Integer, acc: Integer = 0) -> Integer
        if n == 0 { acc } else { count(n - 1, acc: acc + 1) }
      end
      count(100_000)
      """
    When I evaluate the input
    Then the result should be "100000"

  @deep_recursion
  Scenario: Functions that call each other in tail position
    Given the multiline input
      """
      def is_even(n: Integer) -> Boolean
        if n == 0 { true } else { is_odd(n - 1) }
      end
      def is_odd(n: Integer) -> Boolean
        if n == 0 { false } else { is_even(n - 1) }
      end
      [is_even(100_000), is_even(100_001)]
      """
    When I evaluate the input
    Then the result should be "[true, false]"

  @deep_recursion
  Scenario: A tail call to an overload with a literal pattern
    Given the multiline input
      """
      def countdown(0) -> Symbol
        :done
      end
      def countdown(n: Integer) -> Symbol
        countdown(n - 1)
      end
      countdown(100_000)
      """
    When I evaluate the input
    Then the result should be ":done"

  @deep_recursion
  Scenario: A tail call as the last statement of the body
    Given the multiline input
      """
      def down(n: Integer) -> Integer
        if n == 0
          return 0
        end
        down(n - 1)
      end
      down(100_000)
      """
    When I evaluate the input
    Then the result should be "0"

  @deep_recursion
  Scenario: Tail calls in each arm of an if with elsif
    Given the multiline input
      """
      def to_zero(n: Integer) -> Symbol
        if n == 0 { :zero } elsif n > 0 { to_zero(n - 1) } else { to_zero(n + 1) }
      end
      [to_zero(100_000), to_zero(-100_000)]
      """
    When I evaluate the input
    Then the result should be "[:zero, :zero]"

  @deep_recursion
  Scenario: Tail calls in the arms of an expanded if
    Given the multiline input
      """
      def down(n: Integer) -> Integer
        if n == 0
          0
        else
          down(n - 1)
        end
      end
      down(100_000)
      """
    When I evaluate the input
    Then the result should be "0"

  @deep_recursion
  Scenario: A tail call as the last statement of a block
    Given the multiline input
      """
      def down(n: Integer) -> Integer
        if n == 0 {
          0
        } else {
          let m = n - 1
          down(m)
        }
      end
      down(100_000)
      """
    When I evaluate the input
    Then the result should be "0"

  @deep_recursion
  Scenario: A tail call in parentheses
    Given the multiline input
      """
      def down(n: Integer) -> Integer
        if n == 0 { 0 } else { (down(n - 1)) }
      end
      down(100_000)
      """
    When I evaluate the input
    Then the result should be "0"

  @deep_recursion
  Scenario: A return of a tail call as the last statement of the body
    Given the multiline input
      """
      def down(n: Integer) -> Integer
        if n == 0 {
          return 0
        }
        return down(n - 1)
      end
      down(100_000)
      """
    When I evaluate the input
    Then the result should be "0"

  @deep_recursion
  Scenario: A return of a tail call as the last statement of a block in tail position
    Given the multiline input
      """
      def down(n: Integer) -> Integer
        if n == 0 { 0 } else { return down(n - 1) }
      end
      down(100_000)
      """
    When I evaluate the input
    Then the result should be "0"

  @deep_recursion
  Scenario: A piped tail call
    Given the multiline input
      """
      def down(n: Integer) -> Integer
        if n == 0 { 0 } else { (n - 1) |> down }
      end
      def down_by(n: Integer, step: Integer = 1) -> Integer
        if n <= 0 { 0 } else { (n - step) |> down_by(step: step) }
      end
      [down(100_000), down_by(100_000, step: 1)]
      """
    When I evaluate the input
    Then the result should be "[0, 0]"

  Scenario: A call that is not in tail position gives the same value
    Given the multiline input
      """
      def fact(n: Integer) -> Integer
        if n == 0 { 1 } else { n * fact(n - 1) }
      end
      fact(10)
      """
    When I evaluate the input
    Then the result should be "3628800"

  Scenario: A return of a call that is not the last statement gives the same value
    Given the multiline input
      """
      def down(n: Integer) -> Integer
        if n > 0 {
          return down(n - 1)
        }
        0
      end
      down(100)
      """
    When I evaluate the input
    Then the result should be "0"

  Scenario: A tail call to a native function
    Given the multiline input
      """
      def kind(x: Any) -> Type
        typeof(x)
      end
      [kind(1), kind("a")]
      """
    When I evaluate the input
    Then the result should be "[Integer, String]"

  Scenario: A Number result changes the Integer result of a tail call
    Given the multiline input
      """
      def half(n: Integer) -> Integer
        n / 2
      end
      def outer(n: Integer) -> Number
        half(n)
      end
      outer(3)
      """
    When I evaluate the input
    Then the result should be "1.0"

  @deep_recursion
  Scenario: A deep chain of tail calls changes an Integer result to a Number
    Given the multiline input
      """
      def down(n: Integer) -> Number
        if n == 0 { 0 } else { down(n - 1) }
      end
      down(100_000)
      """
    When I evaluate the input
    Then the result should be "0.0"

  Scenario: A wrong result from a tail call names the called function
    Given the multiline input
      """
      def inner() -> String
        1
      end
      def outer() -> String
        inner()
      end
      outer()
      """
    When I evaluate the input
    Then the evaluation should fail with exactly "Runtime Error: Function inner returned Integer, expected String"

  Scenario: A tail call result of the wrong type for the caller names the caller
    Given the multiline input
      """
      def inner() -> String
        "a"
      end
      def outer() -> Integer
        inner()
      end
      outer()
      """
    When I evaluate the input
    Then the evaluation should fail with exactly "Runtime Error: Function outer returned String, expected Integer"

  @deep_recursion
  Scenario: A deep chain of tail calls checks the return type of the first call
    Given the multiline input
      """
      def down(n: Integer) -> Integer
        if n == 0 { 0 } else { down(n - 1) }
      end
      def outer(n: Integer) -> String
        down(n)
      end
      outer(100_000)
      """
    When I evaluate the input
    Then the evaluation should fail with exactly "Runtime Error: Function outer returned Integer, expected String"

  Scenario: A tail call from a const function to a function that is not const
    Given the multiline input
      """
      def stamp() -> Integer
        1
      end
      const def bad() -> Integer
        stamp()
      end
      bad()
      """
    When I evaluate the input
    Then the evaluation should fail with exactly "Runtime Error: Function stamp is not const and cannot be called here"

  @deep_recursion
  Scenario: Deep tail recursion in a const function
    Given the multiline input
      """
      const def down(n: Integer) -> Integer
        if n == 0 { 0 } else { down(n - 1) }
      end
      down(100_000)
      """
    When I evaluate the input
    Then the result should be "0"

  Scenario: Tail calls do not change the unreachable code warning
    Given the multiline input
      """
      def down(n: Integer) -> Integer
        if n == 0 { return 0 }
        return down(n - 1)
        n
      end
      down(10)
      """
    When I evaluate the input
    Then the result should be "0"
    And the evaluation should give 1 warning

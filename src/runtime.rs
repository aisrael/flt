//! Runtimes for the `flt` language

pub mod functions;
pub mod native;
pub mod types;

use std::cmp::Ordering;
use std::collections::HashMap;
use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;

use bigdecimal::num_bigint::BigInt;
use bigdecimal::BigDecimal;
use bigdecimal::ToPrimitive;
use bigdecimal::Zero;
use indexmap::IndexMap;
use num_integer::Integer as _;

use crate::ast::unreachable_lists;
use crate::ast::BinaryOp;
use crate::ast::Expr;
use crate::ast::FunctionCall;
use crate::ast::FunctionDeclaration;
use crate::ast::Identifier;
use crate::ast::Literal;
use crate::ast::ParameterKind;
use crate::ast::Statement;
use crate::ast::TypeExpr;
use crate::ast::UnaryOp;
use crate::errors::ProtectedName;
use crate::errors::RuntimeError;
use crate::parser::parse_statements;
use crate::runtime::functions::Argument;
use crate::runtime::functions::Arguments;
use crate::runtime::functions::FunctionBody;
use crate::runtime::functions::FunctionDefinition;
use crate::runtime::functions::FunctionImplementation;
use crate::runtime::functions::FunctionSignature;
use crate::runtime::functions::KeywordArgument;
use crate::runtime::functions::NativeFunction;
use crate::runtime::native::NativeType;
use crate::runtime::native::NativeTypeInfo;
use crate::runtime::native::NativeValue;
use crate::runtime::types::FunctionType;
use crate::runtime::types::Type;
use crate::utils::escape_string;
use crate::utils::write_name;
use crate::utils::write_number;
use crate::warning::Warning;
use crate::Error;

/// A map key. Keys written in flt source are symbols; only a host can create string keys. A
/// symbol and a string with the same text are different keys.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum MapKey {
    Symbol(String),
    String(String),
}

impl MapKey {
    /// A symbol key, e.g. `:b` in `{b: 1}`
    pub fn symbol<S: Into<String>>(name: S) -> Self {
        MapKey::Symbol(name.into())
    }

    /// A string key, which flt source can't write yet
    pub fn string<S: Into<String>>(s: S) -> Self {
        MapKey::String(s.into())
    }
}

/// A key as the flt value it stands for: a `Symbol` or a `String`
impl From<MapKey> for Value {
    fn from(key: MapKey) -> Self {
        match key {
            MapKey::Symbol(name) => Value::Symbol(name),
            MapKey::String(s) => Value::String(s),
        }
    }
}

/// A map of keys to values, in insertion order. Equality ignores order.
pub type Map = IndexMap<MapKey, Value>;

/// A value in the runtime. An `Integer` and a `Number` with the same value are equal, at any
/// depth, e.g. `[1] == [1.0]`.
#[derive(Clone, Debug)]
pub enum Value {
    /// The `None` value: the empty `Option`, and the result of an `if` with no `else`
    /// whose condition is `false`. Its type is the built-in `None` type.
    None,
    /// A whole number, with arbitrary precision
    Integer(BigInt),
    /// A decimal number, with arbitrary precision
    Number(BigDecimal),
    /// A string value
    String(String),
    /// A boolean value
    Boolean(bool),
    /// A symbol value
    Symbol(String),
    /// A map of keys to values, in insertion order
    Map(Map),
    /// An array of values
    Array(Vec<Value>),
    /// A type as a first-class value
    Type(Type),
    /// A function as a first-class value
    Function(Arc<NativeFunction>),
    /// A value of a native type, created by the host
    Native(NativeValue),
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::None => write!(f, "None"),
            Value::Integer(n) => write!(f, "{n}"),
            Value::Number(n) => write_number(f, n),
            Value::String(s) => write!(f, "\"{}\"", escape_string(s)),
            Value::Boolean(b) => write!(f, "{}", b),
            Value::Symbol(s) => {
                write!(f, ":")?;
                write_name(f, s)
            }
            // Symbol keys print as written in a literal, e.g. `{b: 1, "c d": 2}`. String keys
            // print as `"b" => 1`, which flt can't parse yet.
            Value::Map(m) => {
                write!(f, "{{")?;
                for (i, (k, v)) in m.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    match k {
                        MapKey::Symbol(name) => {
                            write_name(f, name)?;
                            write!(f, ": {v}")?;
                        }
                        MapKey::String(s) => write!(f, "\"{}\" => {v}", escape_string(s))?,
                    }
                }
                write!(f, "}}")
            }
            Value::Array(arr) => {
                write!(f, "[")?;
                for (i, v) in arr.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}", v)?;
                }
                write!(f, "]")
            }
            Value::Type(t) => write!(f, "{t}"),
            Value::Function(function) => write!(f, "<fn {}>", function.name()),
            Value::Native(native) => write!(f, "{native}"),
        }
    }
}

impl Value {
    /// Map a runtime value to its built-in type.
    pub fn type_of(&self) -> Result<Type, Error> {
        match self {
            Value::None => Ok(Type::none()),
            Value::Integer(_) => Ok(Type::integer()),
            Value::Number(_) => Ok(Type::number()),
            Value::String(_) => Ok(Type::string()),
            Value::Boolean(_) => Ok(Type::boolean()),
            Value::Symbol(_) => Ok(Type::symbol()),
            Value::Map(_) => Ok(Type::map()),
            Value::Array(_) => Ok(Type::array()),
            Value::Type(_) => Ok(Type::type_type()),
            Value::Function(function) => Ok(function.r#type()),
            Value::Native(native) => Ok(Type::Native(native.type_info())),
        }
    }

    /// Wraps a host value as an flt value of its native type.
    pub fn native<T: NativeType>(value: T) -> Self {
        Value::Native(NativeValue::new(value))
    }

    /// Borrows the host value inside, if this is a native value of type `T`.
    pub fn get_native<T: NativeType>(&self) -> Option<&T> {
        match self {
            Value::Native(native) => native.get::<T>(),
            _ => None,
        }
    }

    /// Borrows the host value inside, if this is a native value of type `T`, and raises
    /// `Expected <T::NAME>, found <type>` otherwise.
    pub fn downcast_native<T: NativeType>(&self) -> Result<&T, Error> {
        self.get_native::<T>()
            .ok_or_else(|| unexpected_type(T::NAME, self))
    }

    /// The whole number inside an `Integer`, or inside a `Number` with no fraction, to convert
    /// to the integer type `target`. Any other value raises `Expected <expected>, found <type>`,
    /// and a fraction `Cannot convert <number> to <target>`.
    pub(crate) fn to_big_int(&self, expected: &str, target: &'static str) -> Result<BigInt, Error> {
        match self {
            Value::Integer(n) => Ok(n.clone()),
            Value::Number(n) if n.is_integer() => Ok(n.with_scale(0).into_bigint_and_exponent().0),
            Value::Number(n) => Err(cannot_convert(n, target)),
            other => Err(unexpected_type(expected, other)),
        }
    }

    /// The value of an `Integer` or a `Number` as a `BigDecimal`, or `None` for any other value
    pub(crate) fn to_big_decimal(&self) -> Option<BigDecimal> {
        match self {
            Value::Integer(n) => Some(BigDecimal::from(n.clone())),
            Value::Number(n) => Some(n.clone()),
            _ => None,
        }
    }
}

/// Values of the same kind are equal as their contents are, and an `Integer` equals a `Number`
/// with the same value. The `None` value doesn't equal the `None` type here; `==` in flt
/// source adds that.
impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Value::None, Value::None) => true,
            (Value::Integer(a), Value::Integer(b)) => a == b,
            (Value::Number(a), Value::Number(b)) => a == b,
            (Value::Integer(a), Value::Number(b)) | (Value::Number(b), Value::Integer(a)) => {
                BigDecimal::from(a.clone()) == *b
            }
            (Value::String(a), Value::String(b)) => a == b,
            (Value::Boolean(a), Value::Boolean(b)) => a == b,
            (Value::Symbol(a), Value::Symbol(b)) => a == b,
            (Value::Map(a), Value::Map(b)) => a == b,
            (Value::Array(a), Value::Array(b)) => a == b,
            (Value::Type(a), Value::Type(b)) => a == b,
            (Value::Function(a), Value::Function(b)) => a == b,
            (Value::Native(a), Value::Native(b)) => a == b,
            _ => false,
        }
    }
}

/// The error for a native function given `value` where it expected a value of type `expected`.
pub(crate) fn unexpected_type(expected: &str, value: &Value) -> Error {
    match value.type_of() {
        Ok(found) => Error::RuntimeError(RuntimeError::UnexpectedType {
            expected: expected.to_string(),
            found: found.to_string(),
        }),
        Err(error) => error,
    }
}

/// A Rust integer is an `Integer`
impl From<u64> for Value {
    fn from(n: u64) -> Self {
        Value::Integer(BigInt::from(n))
    }
}

/// A Rust integer is an `Integer`
impl From<i64> for Value {
    fn from(n: i64) -> Self {
        Value::Integer(BigInt::from(n))
    }
}

/// A Rust integer is an `Integer`
impl From<usize> for Value {
    fn from(n: usize) -> Self {
        Value::Integer(BigInt::from(n))
    }
}

impl From<BigInt> for Value {
    fn from(n: BigInt) -> Self {
        Value::Integer(n)
    }
}

impl From<BigDecimal> for Value {
    fn from(n: BigDecimal) -> Self {
        Value::Number(n)
    }
}

/// Implements `TryFrom<&Value>` for Rust integer types: the value must be an `Integer`, or a
/// whole `Number`, that fits the type, or it raises `Expected Number, found <type>` or
/// `Cannot convert <n> to <type>`.
macro_rules! try_from_value_for_integers {
    ($($t:ty),*) => {$(
        impl TryFrom<&Value> for $t {
            type Error = Error;

            fn try_from(value: &Value) -> Result<Self, Error> {
                let target = stringify!($t);
                value
                    .to_big_int(&Type::number().to_string(), target)?
                    .to_i128()
                    .and_then(|n| <$t>::try_from(n).ok())
                    .ok_or_else(|| cannot_convert(&number_text(value), target))
            }
        }
    )*};
}

try_from_value_for_integers!(i32, i64, u32, u64, usize);

/// Any `Integer` or `Number` converts to an `f64`, possibly losing precision.
impl TryFrom<&Value> for f64 {
    type Error = Error;

    fn try_from(value: &Value) -> Result<Self, Error> {
        let converted = match value {
            Value::Integer(n) => n.to_f64(),
            Value::Number(n) => n.to_f64(),
            other => return Err(unexpected_type(&Type::number().to_string(), other)),
        };
        converted.ok_or_else(|| cannot_convert(&number_text(value), "f64"))
    }
}

/// A number as an error message shows it, e.g. `2.5` or `-1`, without the `.0` that flt prints
/// on a whole `Number`
fn number_text(value: &Value) -> String {
    match value {
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

/// The error for a number that doesn't fit the Rust number type `target`.
fn cannot_convert(n: &impl fmt::Display, target: &'static str) -> Error {
    Error::RuntimeError(RuntimeError::CannotConvert {
        number: n.to_string(),
        target,
    })
}

/// flt's runtime API: evaluating flt source, registering native functions and native types,
/// and reading and binding global variables. Every runtime implements it, and a host
/// works with a runtime only through it.
///
/// The trait defines operations, not rules. Which names a runtime refuses to bind or register
/// is up to the runtime: [`Runtime::set_variable`] and [`Runtime::check_bindable`] return an
/// error for a name it won't bind, and the `register_*` methods for a name it won't register.
pub trait Runtime {
    /// Parses all of `source` with [`parse_statements`], then evaluates its statements in
    /// order and returns the last one's value, or `None` if there are none.
    ///
    /// Statements are separated by newlines or by `;`. A syntax error, including two
    /// statements on one line with no `;` between them, is an [`Error::ParserError`], and no
    /// statement is evaluated.
    fn eval(&mut self, source: &str) -> Result<Value, Error> {
        let mut value = Value::None;
        for statement in parse_statements(source)? {
            value = self.eval_statement(&statement)?;
        }
        Ok(value)
    }

    /// Evaluates one statement, already parsed.
    fn eval_statement(&mut self, statement: &Statement) -> Result<Value, Error>;

    /// Registers a native function under its name, replacing any function already registered
    /// under that name, unless the runtime refuses the name.
    fn register_function(&mut self, function: NativeFunction) -> Result<(), Error>;

    /// Registers a native type, so that its name evaluates to the type, unless the runtime
    /// refuses the name. Unlike [`Runtime::register_native_type`], it can be called through
    /// `dyn Runtime`.
    fn register_native_type_info(&mut self, info: NativeTypeInfo) -> Result<(), Error>;

    /// Registers the native type `T`, unless the runtime refuses its name.
    fn register_native_type<T: NativeType>(&mut self) -> Result<(), Error>
    where
        Self: Sized,
    {
        self.register_native_type_info(NativeTypeInfo::of::<T>())
    }

    /// A registered native type, by name.
    fn get_native_type(&self, name: &str) -> Option<NativeTypeInfo>;

    /// Assigns `value` to the global variable `name`, as `name = value` does, unless the runtime
    /// refuses the name, or the variable was declared with a type that `value` isn't of.
    fn set_variable(&mut self, name: &str, value: Value) -> Result<(), Error>;

    /// The value of the global variable `name`.
    fn get_variable(&self, name: &str) -> Option<Value>;

    /// Binds `name` to `value` as a constant in the global scope, replacing a variable of that
    /// name, unless the runtime refuses the name, or the name is already a constant
    /// ([ADR 026](https://github.com/aisrael/flt/blob/main/docs/adrs/026-const-in-the-reference-runtime.md)).
    fn declare_constant(&mut self, name: &str, value: Value) -> Result<(), Error>;

    /// Unbinds the global variable or constant `name`, and removes its declared type and its
    /// constant mark, returning its value if it was bound.
    fn remove_binding(&mut self, name: &str) -> Option<Value>;

    /// Checks that `name` can be bound as a variable, returning the error binding it would
    /// raise if it can't.
    fn check_bindable(&self, name: &str) -> Result<(), Error>;

    /// The global function `name`.
    fn get_function(&self, name: &str) -> Option<Arc<NativeFunction>>;
}

/// The reference runtime. Create one with `SimpleRuntime::default()`, which registers the
/// built-in functions, and work with it through the [`Runtime`] trait.
///
/// A global name is a variable, a function, a built-in type or a native type, never more than
/// one:
///
/// - [`Runtime::set_variable`] refuses a built-in type name, a function's name and a native
///   type's name, as `let` does.
/// - [`Runtime::register_function`] refuses a built-in type name, a native type's name and a
///   variable's name, with `Cannot register function <name>: …`.
/// - [`Runtime::register_native_type_info`] refuses a built-in type name, a function's name, a
///   variable's name and an already registered native type's name, with
///   `Cannot register native type <name>: …`.
///
/// Register native types before the functions that use them, and both before evaluating any
/// flt source.
pub struct SimpleRuntime {
    global_scope: GlobalScope,
    /// Which global names the running code sees (ADR 027)
    visibility: Visibility,
    /// Whether the running code can only call `const` functions: the body of a `const def` and
    /// a default of a keyword parameter (ADR 029).
    require_const: bool,
    /// The local scopes, innermost last: the scope of each call to a function declared in flt,
    /// and the scope of each brace block that is running. A name is looked up in the scopes
    /// from `call_base` on, innermost first, then in the global scope.
    frames: Vec<Frame>,
    /// The index in `frames` of the scope of the innermost call, or of the outermost block when
    /// no call is running. A call sees its own scopes and the global names that `visibility`
    /// allows, not the scopes of its caller.
    call_base: usize,
    /// The number of calls to functions declared in flt that are running. A `return` needs one.
    calls: usize,
    /// The warnings that `eval` and `eval_statement` gave since the host last took them
    warnings: Vec<Warning>,
    /// Native types registered by the host, by name
    native_types: HashMap<&'static str, NativeTypeInfo>,
}

impl Default for SimpleRuntime {
    /// A runtime with the built-in native functions (`typeof`) registered in its global scope.
    fn default() -> Self {
        let mut global_scope = GlobalScope::default();
        register_builtins(&mut global_scope);
        Self {
            global_scope,
            visibility: Visibility::Open,
            require_const: false,
            frames: Vec::new(),
            call_base: 0,
            calls: 0,
            warnings: Vec::new(),
            native_types: HashMap::new(),
        }
    }
}

/// Which global names the running code sees (ADR 027).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Visibility {
    /// Top-level code, and the blocks in it, sees every global name.
    Open,
    /// The body of a function declared in flt sees global constants, functions and type names,
    /// but not global variables.
    Body,
}

/// Registers the built-in native functions in `global_scope`.
fn register_builtins(global_scope: &mut GlobalScope) {
    global_scope
        .register_function(NativeFunction::new(
            FunctionDefinition::new(
                "typeof",
                Type::type_type(),
                vec![Argument::new("V", Type::any())],
            )
            .constant(),
            builtin_typeof,
        ))
        .expect("a new global scope has no names in use");
    global_scope
        .register_function(NativeFunction::new(
            FunctionDefinition::new(
                "println",
                Type::none(),
                vec![Argument::new("s", Type::string())],
            ),
            builtin_println,
        ))
        .expect("a new global scope has no names in use");
}

/// `println(s)`: prints `s` and a new line to standard output.
fn builtin_println(args: &Arguments) -> Result<Value, Error> {
    println!("{s}", s = args.get::<&str>("s")?);
    Ok(Value::None)
}

/// `typeof(v)`: the type of `v`. The runtime checks the number of arguments before calling it.
fn builtin_typeof(args: &Arguments) -> Result<Value, Error> {
    Ok(Value::Type(args.get::<&Value>("V")?.type_of()?))
}

impl Runtime for SimpleRuntime {
    fn eval_statement(&mut self, statement: &Statement) -> Result<Value, Error> {
        match statement {
            Statement::Expr(expr) => self.eval_expr(expr),
            // The name and the type are checked first, so neither `let Number = f()` nor
            // `let x: Foo = f()` calls `f`.
            Statement::Let { name, r#type, expr } => {
                self.eval_declaration(name, r#type.as_ref(), expr, false)
            }
            // A constant is declared as a variable is, and marked in the scope that declares it.
            Statement::Const { name, r#type, expr } => {
                self.eval_declaration(name, r#type.as_ref(), expr, true)
            }
            // An assignment changes the nearest binding of the name: in a block or the scope of
            // the call, innermost first, else global. With none, it declares the name, in the
            // innermost block or the scope of the call if there is one.
            Statement::Assign(name, expr) => {
                self.global_scope.check_bindable(name)?;
                self.check_assignable(name)?;
                let value = self.eval_expr(expr)?;
                // A global variable is not a binding that a function body sees, so an assignment
                // there declares a local. A global constant was refused above.
                let global =
                    self.global_scope.has_variable(name) && self.sees_global_variable(name);
                let scopes = self.local_scopes_mut();
                match scopes
                    .iter()
                    .rposition(|frame| frame.variables.contains_key(name.0.as_str()))
                {
                    Some(index) => scopes[index].set(name, value),
                    None => match scopes.last_mut() {
                        Some(frame) if !global => frame.declare(name, None, value, false),
                        _ => self.global_scope.set_variable(name, value),
                    },
                }
            }
            Statement::Def(declaration) => {
                self.define_function(declaration)?;
                Ok(Value::None)
            }
            // The signal leaves the statements and expressions around the `return`, which
            // close their scopes as an error does, up to `call_function`.
            Statement::Return(expr) => {
                if self.calls == 0 {
                    return Err(Error::RuntimeError(RuntimeError::ReturnOutsideFunction));
                }
                let value = match expr {
                    Some(expr) => self.eval_expr(expr)?,
                    None => Value::None,
                };
                Err(Error::Return(Box::new(value)))
            }
        }
    }

    fn register_function(&mut self, function: NativeFunction) -> Result<(), Error> {
        self.global_scope.register_function(function)
    }

    fn register_native_type_info(&mut self, info: NativeTypeInfo) -> Result<(), Error> {
        let name = info.name();
        let reason = if Type::is_builtin_name(name) {
            ProtectedName::BuiltinType
        } else if self.global_scope.has_function(name) {
            ProtectedName::Function
        } else if self.global_scope.has_variable(name) {
            ProtectedName::Variable
        } else if self.native_types.contains_key(name) {
            ProtectedName::NativeType
        } else {
            self.native_types.insert(name, info);
            self.global_scope.protect_native_type_name(name);
            return Ok(());
        };
        Err(cannot_register("native type", name, reason))
    }

    fn get_native_type(&self, name: &str) -> Option<NativeTypeInfo> {
        self.native_types.get(name).copied()
    }

    fn set_variable(&mut self, name: &str, value: Value) -> Result<(), Error> {
        self.global_scope.set_variable(name, value).map(|_| ())
    }

    fn get_variable(&self, name: &str) -> Option<Value> {
        self.global_scope.get_variable(name).cloned()
    }

    fn declare_constant(&mut self, name: &str, value: Value) -> Result<(), Error> {
        self.global_scope.declare_constant(name, value)
    }

    fn remove_binding(&mut self, name: &str) -> Option<Value> {
        self.global_scope.remove_binding(name)
    }

    fn check_bindable(&self, name: &str) -> Result<(), Error> {
        self.global_scope.check_bindable(name)
    }

    fn get_function(&self, name: &str) -> Option<Arc<NativeFunction>> {
        self.global_scope.get_function(name).cloned()
    }
}

impl SimpleRuntime {
    /// Takes the warnings that `eval` and `eval_statement` gave since the last call, oldest
    /// first, and clears them ([ADR 024](https://github.com/aisrael/flt/blob/main/docs/adrs/024-unreachable-code-warning.md)).
    pub fn take_warnings(&mut self) -> Vec<Warning> {
        std::mem::take(&mut self.warnings)
    }

    /// The scopes that the running code sees besides the global scope, outermost first: those
    /// of the innermost call, and the blocks inside it.
    fn local_scopes_mut(&mut self) -> &mut [Frame] {
        &mut self.frames[self.call_base..]
    }

    /// Declares `name`, as a constant if `constant` is true, after it evaluates `expr`. The
    /// runtime checks the name and the type first, so neither `let Number = f()` nor
    /// `const X = f()` with `X` a constant calls `f`. A declaration that hides a constant of an
    /// outer scope gives a [`Warning::ConstantHidden`] once it is made.
    fn eval_declaration(
        &mut self,
        name: &Identifier,
        r#type: Option<&TypeExpr>,
        expr: &Expr,
        constant: bool,
    ) -> Result<Value, Error> {
        self.global_scope.check_bindable(name)?;
        self.check_declarable(name)?;
        let r#type = r#type.map(|r#type| self.resolve_type(r#type)).transpose()?;
        let value = self.eval_expr(expr)?;
        let hides = self.hides_constant(name);
        let value = match self.local_scopes_mut().last_mut() {
            Some(frame) => frame.declare(name, r#type, value, constant),
            None => self
                .global_scope
                .declare_variable(name, r#type, value, constant),
        }?;
        if hides {
            self.warnings.push(Warning::ConstantHidden {
                name: name.0.clone(),
            });
        }
        Ok(value)
    }

    /// Checks that a declaration of `name` doesn't rebind a constant of the scope that would
    /// declare it: the innermost block or call, else the global scope.
    fn check_declarable(&mut self, name: &str) -> Result<(), Error> {
        let constant = match self.local_scopes_mut().last() {
            Some(frame) => frame.constants.contains(name),
            None => self.global_scope.is_constant(name),
        };
        if constant {
            return Err(constant_rebound(name));
        }
        Ok(())
    }

    /// Checks that an assignment to `name` doesn't change a constant: the nearest binding of
    /// the name, if there is one, must not be one.
    fn check_assignable(&mut self, name: &str) -> Result<(), Error> {
        let global_constant = self.global_scope.is_constant(name);
        let scopes = self.local_scopes_mut();
        let constant = match scopes
            .iter()
            .rposition(|frame| frame.variables.contains_key(name))
        {
            Some(index) => scopes[index].constants.contains(name),
            None => global_constant,
        };
        if constant {
            return Err(constant_rebound(name));
        }
        Ok(())
    }

    /// Whether a declaration of `name` in the innermost scope would hide a constant of an outer
    /// scope. A name that the innermost scope already binds was reported when it was declared.
    fn hides_constant(&mut self, name: &str) -> bool {
        let global_constant = self.global_scope.is_constant(name);
        let scopes = self.local_scopes_mut();
        let Some((innermost, outer)) = scopes.split_last() else {
            return false;
        };
        !innermost.variables.contains_key(name)
            && (global_constant || outer.iter().any(|frame| frame.constants.contains(name)))
    }

    /// Evaluates `statements` in order, in the current scope, and gives the value of the last
    /// one, or `None` if there are none. The first error stops it.
    fn eval_statements(&mut self, statements: &[Statement]) -> Result<Value, Error> {
        let mut value = Value::None;
        for statement in statements {
            value = self.eval_statement(statement)?;
        }
        Ok(value)
    }

    /// Whether the running code sees the global variable or constant `name`. Top-level code
    /// sees every one. A function body and a default see only constants (ADR 027).
    fn sees_global_variable(&self, name: &str) -> bool {
        self.visibility == Visibility::Open || self.global_scope.is_constant(name)
    }

    /// Looks up `name` as a variable, then a global function, then a built-in type name, then
    /// a native type name. A name is never more than one of these, since a binding can't
    /// shadow a function or a type, so the order doesn't change the result.
    fn lookup(&self, name: &str) -> Option<Value> {
        self.frames[self.call_base..]
            .iter()
            .rev()
            .find_map(|frame| frame.variables.get(name))
            .or_else(|| {
                self.global_scope
                    .get_variable(name)
                    .filter(|_| self.sees_global_variable(name))
            })
            .cloned()
            .or_else(|| {
                self.global_scope
                    .get_function(name)
                    .cloned()
                    .map(Value::Function)
            })
            .or_else(|| Type::builtin_named(name).map(Value::Type))
            .or_else(|| {
                self.get_native_type(name)
                    .map(|info| Value::Type(Type::Native(info)))
            })
    }

    /// Resolves a type written in a declaration: a built-in type name, including `Any`, a
    /// native type's name, or a union of types. Any other name raises `Unknown type: <name>`.
    fn resolve_type(&self, r#type: &TypeExpr) -> Result<Type, Error> {
        match r#type {
            TypeExpr::Name(name) if name == "Any" => Ok(Type::any()),
            TypeExpr::Name(name) => Type::builtin_named(name)
                .or_else(|| self.get_native_type(name).map(Type::Native))
                .ok_or_else(|| Error::RuntimeError(RuntimeError::UnknownType(name.clone()))),
            TypeExpr::Union(members) => {
                let mut union = Type::Union(vec![]);
                for member in members {
                    union = Type::union(union, self.resolve_type(member)?);
                }
                Ok(union)
            }
        }
    }

    /// Calls the function bound to `name` with already-evaluated arguments. `name` resolves
    /// like an identifier.
    fn call_function(
        &mut self,
        name: &str,
        args: Vec<Value>,
        keywords: Map,
    ) -> Result<Value, Error> {
        let function = self.callee(name)?;
        if function.is_declared_in_flt() {
            self.call_declared_function(TailCall {
                function,
                args,
                keywords,
            })
        } else {
            function.call_with_keywords(&args, keywords)
        }
    }

    /// Looks up the function that a call to `name` calls, and checks that the running code
    /// can call it.
    fn callee(&self, name: &str) -> Result<Arc<NativeFunction>, Error> {
        match self.lookup(name) {
            // The code that runs must be `const`, so the function must be too (ADR 029)
            Some(Value::Function(function))
                if self.require_const && !function.definition.is_const =>
            {
                Err(Error::RuntimeError(RuntimeError::NonConstFunctionCall(
                    name.to_string(),
                )))
            }
            Some(Value::Function(function)) => Ok(function),
            Some(_) => Err(Error::RuntimeError(RuntimeError::NotCallable(
                name.to_string(),
            ))),
            None => Err(Error::RuntimeError(RuntimeError::UndefinedFunction(
                name.to_string(),
            ))),
        }
    }

    /// Calls `name` from tail position (ADR 031). A function declared in flt does not run
    /// here: the result tells the call that runs to call it in its place. A native function
    /// runs as usual. The lookup and the `const` check happen here, in the caller's context.
    fn tail_call(&mut self, name: &str, args: Vec<Value>, keywords: Map) -> Result<Flow, Error> {
        let function = self.callee(name)?;
        if function.is_declared_in_flt() {
            Ok(Flow::TailCall(TailCall {
                function,
                args,
                keywords,
            }))
        } else {
            function
                .call_with_keywords(&args, keywords)
                .map(Flow::Value)
        }
    }

    /// Declares a function with `def`, or adds an overload to a function declared in flt.
    /// Raises `DefNotAtTopLevel` inside a block or a function body, `NameAlreadyBound` if the
    /// name is a built-in type, a native type, a variable or a function the host registered,
    /// and `DuplicateOverload` if an overload with equal parameter types exists.
    fn define_function(&mut self, declaration: &FunctionDeclaration) -> Result<(), Error> {
        let name = declaration.name.0.as_str();
        // Local scopes exist only inside a block or the body of a function
        if !self.frames.is_empty() {
            return Err(Error::RuntimeError(RuntimeError::DefNotAtTopLevel {
                name: name.to_string(),
            }));
        }
        let existing = self.global_scope.get_function(name).cloned();
        let reason = if Type::is_builtin_name(name) {
            Some(ProtectedName::BuiltinType)
        } else if self.get_native_type(name).is_some() {
            Some(ProtectedName::NativeType)
        } else if self.global_scope.has_variable(name) {
            Some(ProtectedName::Variable)
        } else if existing.as_ref().is_some_and(|f| !f.is_declared_in_flt()) {
            Some(ProtectedName::Function)
        } else {
            None
        };
        if let Some(reason) = reason {
            return Err(Error::RuntimeError(RuntimeError::NameAlreadyBound {
                name: name.to_string(),
                reason,
            }));
        }
        let mut arguments = Vec::new();
        let mut keywords = Vec::new();
        let mut defaults = Vec::new();
        let mut rest_keywords = None;
        let mut rest_name = None;
        for param in &declaration.params {
            // A literal pattern has no name to bind
            if let ParameterKind::Pattern(literal) = &param.kind {
                arguments.push(Argument::new("", Type::literal(literal.clone())));
                continue;
            }
            let param_name = param.name.0.clone();
            self.global_scope.check_bindable(&param_name)?;
            let r#type = self.resolve_type(&param.r#type)?;
            match &param.kind {
                ParameterKind::Positional => arguments.push(Argument::new(param_name, r#type)),
                ParameterKind::Variadic => arguments.push(Argument::variadic(param_name, r#type)),
                ParameterKind::Keyword(default) => {
                    defaults.push((param_name.clone(), default.clone()));
                    keywords.push(KeywordArgument {
                        name: param_name,
                        r#type,
                        default: Value::None,
                    });
                }
                ParameterKind::RestKeywords => {
                    rest_keywords = Some(r#type);
                    rest_name = Some(param_name);
                }
                ParameterKind::Pattern(_) => unreachable!("a pattern is handled above"),
            }
        }
        let return_type = match &declaration.return_type {
            Some(r#type) => self.resolve_type(r#type)?,
            None => Type::none(),
        };
        let mut signature = FunctionSignature::new(arguments, return_type);
        signature.keywords = keywords;
        signature.rest_keywords = rest_keywords;
        signature.implementation = FunctionImplementation::Declared(Arc::new(FunctionBody {
            statements: declaration.body.clone(),
            defaults,
            rest_keywords: rest_name,
        }));
        // All overloads of a function are `const`, or none is. This comes before the check for
        // a duplicate.
        if let Some(function) = &existing {
            if function.definition.is_const != declaration.is_const {
                return Err(Error::RuntimeError(RuntimeError::ConstOverloadMismatch {
                    name: name.to_string(),
                    function_is_const: function.definition.is_const,
                }));
            }
        }
        let mut overloads = existing
            .map(|function| function.definition.overloads.clone())
            .unwrap_or_default();
        if overloads
            .iter()
            .any(|overload| overload.same_parameters(&signature))
        {
            return Err(Error::RuntimeError(RuntimeError::DuplicateOverload {
                name: name.to_string(),
                overload: {
                    let function_type = FunctionType::from(&signature);
                    Type::Function(if declaration.is_const {
                        function_type.constant()
                    } else {
                        function_type
                    })
                    .to_string()
                },
            }));
        }
        overloads.push(signature);
        let owned_name = name.to_string();
        self.global_scope.set_function(NativeFunction::new(
            FunctionDefinition {
                name: owned_name.clone(),
                overloads,
                is_const: declaration.is_const,
            },
            move |_| {
                Err(Error::RuntimeError(RuntimeError::DeclaredInFlt(
                    owned_name.clone(),
                )))
            },
        ));
        // The function is declared, so warn about its body, once for each list of statements
        // with a statement after a `return`
        for _ in 0..unreachable_lists(&declaration.body) {
            self.warnings.push(Warning::UnreachableCode {
                function: name.to_string(),
            });
        }
        Ok(())
    }

    /// Calls a function declared in flt, and checks the result against the return type.
    ///
    /// A tail call in the body does not run inside this call (ADR 031). The body gives it back,
    /// and this call runs it in place of the body that made it, in a loop, so that a chain of
    /// tail calls does not grow the Rust stack. Each call in the chain still checks its result
    /// against its return type, from the last call to the first.
    fn call_declared_function(&mut self, call: TailCall) -> Result<Value, Error> {
        // The return checks of the calls in the chain: the innermost one, and the ones outside
        // it, outermost first. Most calls make no tail call, so the innermost check is kept
        // apart, and those calls allocate nothing for their checks.
        let mut outer_checks: Vec<ReturnCheck> = Vec::new();
        let mut call = call;
        let mut innermost: Option<ReturnCheck> = None;
        loop {
            let (overload, flow) =
                self.run_declared_body(&call.function, &call.args, call.keywords)?;
            let check = ReturnCheck {
                function: call.function,
                overload,
            };
            // Of two checks next to each other with the same return type, only the inner one
            // can fail, and it names the inner function. Thus keep only that one, so that tail
            // recursion uses constant space.
            if let Some(previous) = innermost.replace(check) {
                if innermost.as_ref().map(ReturnCheck::return_type) != Some(previous.return_type())
                {
                    outer_checks.push(previous);
                }
            }
            match flow {
                Flow::Value(value) => {
                    return innermost
                        .iter()
                        .chain(outer_checks.iter().rev())
                        .try_fold(value, |value, check| check.apply(value));
                }
                Flow::TailCall(next) => call = next,
            }
        }
    }

    /// Runs the body of one call to a function declared in flt: picks the overload, evaluates
    /// the defaults of the keywords the call leaves out, binds the parameters in a new scope,
    /// and runs the body. Gives the index of the overload that ran, and the value of the body
    /// or the tail call that ends it. It does not check the return type.
    fn run_declared_body(
        &mut self,
        function: &NativeFunction,
        args: &[Value],
        mut keywords: Map,
    ) -> Result<(usize, Flow), Error> {
        let name = function.name();
        let signature = function.definition.resolve(args, &keywords)?;
        let overload = function
            .definition
            .overloads
            .iter()
            .position(|candidate| std::ptr::eq(candidate, signature))
            .expect("resolve gives one of the overloads");
        let FunctionImplementation::Declared(body) = signature.implementation.clone() else {
            unreachable!("an overload of a function declared in flt has a body");
        };
        // A default sees what a body sees, but not the parameters or the caller's variables
        // (ADR 027). It can only call `const` functions (ADR 029).
        for (keyword, default) in &body.defaults {
            let key = MapKey::symbol(keyword.as_str());
            if keywords.contains_key(&key) {
                continue;
            }
            let caller_frames = std::mem::take(&mut self.frames);
            let caller_base = std::mem::take(&mut self.call_base);
            let caller_visibility = std::mem::replace(&mut self.visibility, Visibility::Body);
            let caller_const = std::mem::replace(&mut self.require_const, true);
            let value = self.eval_expr(default);
            self.require_const = caller_const;
            self.visibility = caller_visibility;
            self.frames = caller_frames;
            self.call_base = caller_base;
            let value = value?;
            let expected = signature
                .keyword_type(keyword)
                .expect("a default belongs to a declared keyword");
            if !expected.accepts(&value) {
                return Err(Error::RuntimeError(RuntimeError::KeywordTypeMismatch {
                    name: name.to_string(),
                    key: keyword.clone(),
                    expected: expected.to_string(),
                    found: value.type_of()?.to_string(),
                }));
            }
            keywords.insert(key, value);
        }
        let keywords = signature.bind_keywords(name, keywords)?;
        let (args, keywords) = signature.coerce_call(args, keywords);

        let mut frame = Frame::default();
        let minimum = signature.minimum_arguments();
        for (argument, value) in signature.arguments.iter().zip(&args) {
            // A literal pattern has no name, so the body can't read it
            if !argument.variadic && !matches!(argument.r#type, Type::Literal(_)) {
                frame.bind(&argument.name, argument.r#type.clone(), value.clone());
            }
        }
        if let Some(variadic) = signature.arguments.iter().find(|a| a.variadic) {
            frame.bind(
                &variadic.name,
                Type::array(),
                Value::Array(args[minimum..].to_vec()),
            );
        }
        let mut rest = keywords.clone();
        for keyword in &signature.keywords {
            if let Some(value) = rest.shift_remove(&MapKey::symbol(keyword.name.as_str())) {
                frame.bind(&keyword.name, keyword.r#type.clone(), value);
            }
        }
        if let Some(rest_name) = &body.rest_keywords {
            frame.bind(rest_name, Type::map(), Value::Map(rest));
        }

        let caller_base = self.call_base;
        self.call_base = self.frames.len();
        self.frames.push(frame);
        self.calls += 1;
        let caller_visibility = std::mem::replace(&mut self.visibility, Visibility::Body);
        // The body of a `const` function can only call other `const` functions. Any other body can
        // call any function.
        let caller_const = std::mem::replace(&mut self.require_const, function.definition.is_const);
        let result = self.eval_tail_statements(&body.statements);
        self.require_const = caller_const;
        self.visibility = caller_visibility;
        self.calls -= 1;
        self.frames.truncate(self.call_base);
        self.call_base = caller_base;
        // A `return` gives the value of the call. It is checked like the last statement's.
        let flow = match result {
            Err(Error::Return(value)) => Flow::Value(*value),
            other => other?,
        };
        Ok((overload, flow))
    }

    /// Evaluates the statements at the end of a function body, or of a block in tail position,
    /// as `eval_statements` does. The last statement is in tail position (ADR 031).
    fn eval_tail_statements(&mut self, statements: &[Statement]) -> Result<Flow, Error> {
        let Some((last, others)) = statements.split_last() else {
            return Ok(Flow::Value(Value::None));
        };
        for statement in others {
            self.eval_statement(statement)?;
        }
        match last {
            Statement::Expr(expr) => self.eval_tail_expr(expr),
            // The `return` is the last statement of the body, or of a block in tail position,
            // so its value is the value of the call.
            Statement::Return(Some(expr)) if self.calls > 0 => self.eval_tail_expr(expr),
            other => self.eval_statement(other).map(Flow::Value),
        }
    }

    /// Evaluates an expression in tail position, as `eval_expr` does, except that a call to a
    /// function declared in flt gives a `Flow::TailCall` and does not run (ADR 031). A block
    /// closes its scope before the call runs.
    fn eval_tail_expr(&mut self, expr: &Expr) -> Result<Flow, Error> {
        match expr {
            Expr::IfExpr {
                condition,
                then_branch,
                else_branch,
            } => {
                if self.eval_condition(condition)? {
                    self.eval_tail_expr(then_branch)
                } else {
                    match else_branch {
                        Some(expr) => self.eval_tail_expr(expr),
                        None => Ok(Flow::Value(Value::None)),
                    }
                }
            }
            Expr::Block(statements) => {
                let depth = self.frames.len();
                self.frames.push(Frame::default());
                let result = self.eval_tail_statements(statements);
                self.frames.truncate(depth);
                result
            }
            Expr::Parenthesized(inner) => self.eval_tail_expr(inner),
            Expr::FunctionCall(call) => {
                let (args, keywords) = self.eval_call_arguments(call, None)?;
                self.tail_call(call.name.0.as_str(), args, keywords)
            }
            Expr::BinaryExpr(left, BinaryOp::Pipe, right) => {
                let value = self.eval_expr(left)?;
                match right.as_ref() {
                    Expr::FunctionCall(call) => {
                        let (args, keywords) = self.eval_call_arguments(call, Some(value))?;
                        self.tail_call(call.name.0.as_str(), args, keywords)
                    }
                    Expr::Ident(name) => self.tail_call(name.as_str(), vec![value], Map::new()),
                    other => Err(Error::RuntimeError(RuntimeError::InvalidPipeTarget(
                        other.to_string(),
                    ))),
                }
            }
            other => self.eval_expr(other).map(Flow::Value),
        }
    }

    /// Evaluates the condition of an `if`, which must be a `Boolean`.
    fn eval_condition(&mut self, condition: &Expr) -> Result<bool, Error> {
        match self.eval_expr(condition)? {
            Value::Boolean(b) => Ok(b),
            _ => Err(Error::RuntimeError(RuntimeError::InvalidOperandType)),
        }
    }

    /// Evaluates a call's positional arguments, then its keyword values, each left to right,
    /// and calls the function. A piped value goes before the positional arguments.
    fn eval_function_call(
        &mut self,
        call: &FunctionCall,
        piped: Option<Value>,
    ) -> Result<Value, Error> {
        let (args, keywords) = self.eval_call_arguments(call, piped)?;
        self.call_function(call.name.0.as_str(), args, keywords)
    }

    /// Evaluates a call's positional arguments, then its keyword values, each left to right.
    /// A piped value goes before the positional arguments.
    fn eval_call_arguments(
        &mut self,
        call: &FunctionCall,
        piped: Option<Value>,
    ) -> Result<(Vec<Value>, Map), Error> {
        let mut args: Vec<Value> = piped.into_iter().collect();
        for arg in &call.positional_args {
            args.push(self.eval_expr(arg)?);
        }
        let mut keywords = Map::new();
        for (key, value) in &call.keyword_args {
            let value = self.eval_expr(value)?;
            keywords.insert(MapKey::symbol(key.as_str()), value);
        }
        Ok((args, keywords))
    }

    fn eval_expr(&mut self, expr: &Expr) -> Result<Value, Error> {
        match expr {
            Expr::Literal(lit) => Ok(Self::literal_to_value(lit)),
            Expr::Ident(s) => self
                .lookup(s.as_str())
                .ok_or_else(|| Error::RuntimeError(RuntimeError::UnboundIdentifier(s.clone()))),
            Expr::IfExpr {
                condition,
                then_branch,
                else_branch,
            } => {
                if self.eval_condition(condition)? {
                    self.eval_expr(then_branch)
                } else {
                    match else_branch {
                        Some(expr) => self.eval_expr(expr),
                        None => Ok(Value::None),
                    }
                }
            }
            // A block has a scope of its own, which is gone when the block ends, or when an
            // error stops it.
            Expr::Block(statements) => {
                let depth = self.frames.len();
                self.frames.push(Frame::default());
                let result = self.eval_statements(statements);
                self.frames.truncate(depth);
                result
            }
            Expr::UnaryExpr(op, inner) => {
                let val = self.eval_expr(inner)?;
                Self::eval_unary(*op, &val)
            }
            // `x |> f(a, ..., k: v)` calls `f(x, a, ..., k: v)`, and `x |> f` calls `f(x)`.
            // The right side is never evaluated on its own.
            Expr::BinaryExpr(left, BinaryOp::Pipe, right) => {
                let value = self.eval_expr(left)?;
                match right.as_ref() {
                    Expr::FunctionCall(call) => self.eval_function_call(call, Some(value)),
                    Expr::Ident(name) => self.call_function(name.as_str(), vec![value], Map::new()),
                    other => Err(Error::RuntimeError(RuntimeError::InvalidPipeTarget(
                        other.to_string(),
                    ))),
                }
            }
            Expr::BinaryExpr(left, op, right) => {
                let l = self.eval_expr(left)?;
                let r = self.eval_expr(right)?;
                Self::eval_binary(&l, *op, &r)
            }
            Expr::FunctionCall(call) => self.eval_function_call(call, None),
            Expr::Parenthesized(inner) => self.eval_expr(inner),
            Expr::FieldAccess(inner, field) => {
                let value = self.eval_expr(inner)?;
                match value {
                    Value::Map(m) => m.get(&MapKey::symbol(field)).cloned().ok_or_else(|| {
                        Error::RuntimeError(RuntimeError::NoSuchField(field.clone()))
                    }),
                    _ => Err(Error::RuntimeError(RuntimeError::InvalidOperandType)),
                }
            }
            Expr::MapLiteral(entries) => {
                let mut map = Map::new();
                for kv in entries {
                    let value = self.eval_expr(&kv.value)?;
                    map.insert(MapKey::symbol(kv.key.as_str()), value);
                }
                Ok(Value::Map(map))
            }
            Expr::ArrayLiteral(elems) => {
                let values = elems
                    .iter()
                    .map(|e| self.eval_expr(e))
                    .collect::<Result<Vec<Value>, Error>>()?;
                Ok(Value::Array(values))
            }
            Expr::Keyword(_) => Err(Error::RuntimeError(RuntimeError::InvalidOperandType)),
        }
    }

    fn literal_to_value(lit: &Literal) -> Value {
        match lit {
            Literal::Integer(n) => Value::Integer(n.clone()),
            Literal::Number(n) => Value::Number(n.as_ref().clone()),
            Literal::String(s) => Value::String(s.clone()),
            Literal::Boolean(b) => Value::Boolean(*b),
            Literal::Symbol(s) => Value::Symbol(s.clone()),
            Literal::None => Value::None,
        }
    }

    fn eval_unary(op: UnaryOp, inner: &Value) -> Result<Value, Error> {
        match op {
            UnaryOp::Not => match inner {
                Value::Boolean(b) => Ok(Value::Boolean(!b)),
                _ => Err(Error::RuntimeError(RuntimeError::InvalidOperandType)),
            },
            UnaryOp::Plus => match inner {
                Value::Integer(_) | Value::Number(_) => Ok(inner.clone()),
                _ => Err(Error::RuntimeError(RuntimeError::InvalidOperandType)),
            },
            UnaryOp::Minus => match inner {
                Value::Integer(n) => Ok(Value::Integer(-n.clone())),
                Value::Number(n) => Ok(Value::Number(-n.clone())),
                _ => Err(Error::RuntimeError(RuntimeError::InvalidOperandType)),
            },
        }
    }

    fn eval_binary(l: &Value, op: BinaryOp, r: &Value) -> Result<Value, Error> {
        match op {
            BinaryOp::Add => Self::arithmetic(l, r, |a, b| a + b, |a, b| a + b),
            BinaryOp::Sub => Self::arithmetic(l, r, |a, b| a - b, |a, b| a - b),
            BinaryOp::Mul => Self::arithmetic(l, r, |a, b| a * b, |a, b| a * b),
            BinaryOp::Div => match Operands::of(l, r)? {
                Operands::Integers(a, b) => Self::floor_div(&a, &b),
                Operands::Numbers(_, b) if b.is_zero() => {
                    Err(Error::RuntimeError(RuntimeError::DivisionByZero))
                }
                Operands::Numbers(a, b) => Ok(Value::Number(a / b)),
            },
            // `//` takes only integers, for now
            BinaryOp::FloorDiv => match (l, r) {
                (Value::Integer(a), Value::Integer(b)) => Self::floor_div(a, b),
                _ => Err(Error::RuntimeError(RuntimeError::InvalidOperandType)),
            },
            BinaryOp::And => Self::binary_bool(l, r, |a, b| a && b),
            BinaryOp::Or => Self::binary_bool(l, r, |a, b| a || b),
            BinaryOp::Xor => Self::binary_bool(l, r, |a, b| a ^ b),
            BinaryOp::BitAnd | BinaryOp::BitOr | BinaryOp::BitXor => {
                Err(Error::RuntimeError(RuntimeError::InvalidOperandType))
            }
            BinaryOp::Concat => Self::binary_string(l, r),
            BinaryOp::Eq => Ok(Value::Boolean(Self::values_equal(l, r))),
            BinaryOp::Ne => Ok(Value::Boolean(!Self::values_equal(l, r))),
            BinaryOp::Lt => Self::binary_compare(l, r, Ordering::is_lt),
            BinaryOp::Gt => Self::binary_compare(l, r, Ordering::is_gt),
            BinaryOp::Lte => Self::binary_compare(l, r, Ordering::is_le),
            BinaryOp::Gte => Self::binary_compare(l, r, Ordering::is_ge),
            BinaryOp::Pipe => unreachable!("pipes are evaluated by eval_expr"),
        }
    }

    /// Equality for `==` and `!=`. `None` is both a value and a type, so the `None`
    /// value equals the `None` type (e.g. `typeof(None) == None`).
    fn values_equal(l: &Value, r: &Value) -> bool {
        match (l, r) {
            (Value::None, Value::Type(t)) | (Value::Type(t), Value::None) => *t == Type::none(),
            _ => l == r,
        }
    }

    /// `+`, `-` or `*`: `integers` on two integers, and `numbers` otherwise
    fn arithmetic(
        l: &Value,
        r: &Value,
        integers: impl FnOnce(BigInt, BigInt) -> BigInt,
        numbers: impl FnOnce(BigDecimal, BigDecimal) -> BigDecimal,
    ) -> Result<Value, Error> {
        Ok(match Operands::of(l, r)? {
            Operands::Integers(a, b) => Value::Integer(integers(a, b)),
            Operands::Numbers(a, b) => Value::Number(numbers(a, b)),
        })
    }

    /// `a / b` rounded toward negative infinity, as `/` and `//` divide two integers
    fn floor_div(a: &BigInt, b: &BigInt) -> Result<Value, Error> {
        if b.is_zero() {
            Err(Error::RuntimeError(RuntimeError::DivisionByZero))
        } else {
            Ok(Value::Integer(a.div_floor(b)))
        }
    }

    fn binary_bool<F>(l: &Value, r: &Value, f: F) -> Result<Value, Error>
    where
        F: FnOnce(bool, bool) -> bool,
    {
        match (l, r) {
            (Value::Boolean(a), Value::Boolean(b)) => Ok(Value::Boolean(f(*a, *b))),
            _ => Err(Error::RuntimeError(RuntimeError::InvalidOperandType)),
        }
    }

    fn binary_compare<F>(l: &Value, r: &Value, f: F) -> Result<Value, Error>
    where
        F: FnOnce(Ordering) -> bool,
    {
        let ordering = match Operands::of(l, r)? {
            Operands::Integers(a, b) => a.cmp(&b),
            Operands::Numbers(a, b) => a.cmp(&b),
        };
        Ok(Value::Boolean(f(ordering)))
    }

    fn value_to_concat_str(v: &Value) -> String {
        match v {
            Value::Integer(_) | Value::Number(_) => v.to_string(),
            Value::String(s) => s.clone(),
            Value::Boolean(b) => b.to_string(),
            Value::Symbol(s) => s.clone(),
            _ => String::new(),
        }
    }

    fn binary_string(l: &Value, r: &Value) -> Result<Value, Error> {
        let a = Self::value_to_concat_str(l);
        let b = Self::value_to_concat_str(r);
        Ok(Value::String(format!("{}{}", a, b)))
    }
}

/// The operands of an arithmetic operator or a comparison: two integers, or else two numbers,
/// with an integer operand converted to a number
enum Operands {
    Integers(BigInt, BigInt),
    Numbers(BigDecimal, BigDecimal),
}

impl Operands {
    /// The operands, or `Invalid Operand Type` if either isn't an `Integer` or a `Number`
    fn of(l: &Value, r: &Value) -> Result<Self, Error> {
        if let (Value::Integer(a), Value::Integer(b)) = (l, r) {
            return Ok(Operands::Integers(a.clone(), b.clone()));
        }
        match (l.to_big_decimal(), r.to_big_decimal()) {
            (Some(a), Some(b)) => Ok(Operands::Numbers(a, b)),
            _ => Err(Error::RuntimeError(RuntimeError::InvalidOperandType)),
        }
    }
}

/// The error for registering a `kind` of thing, a function or a native type, under `name`,
/// which is already `reason`.
fn cannot_register(kind: &'static str, name: &str, reason: ProtectedName) -> Error {
    Error::RuntimeError(RuntimeError::CannotRegister {
        kind,
        name: name.to_string(),
        reason,
    })
}

/// `value` as it's bound to the variable `name`, declared with `type`: converted for the type,
/// e.g. an `Integer` to a `Number`, or the error if `type` doesn't accept it.
fn check_variable_type(name: &str, r#type: &Type, value: Value) -> Result<Value, Error> {
    if r#type.accepts(&value) {
        return Ok(r#type.coerce(value));
    }
    Err(Error::RuntimeError(RuntimeError::VariableTypeMismatch {
        name: name.to_string(),
        expected: r#type.to_string(),
        found: value.type_of()?.to_string(),
    }))
}

/// The error for binding `name`, which is a constant of the scope.
fn constant_rebound(name: &str) -> Error {
    Error::RuntimeError(RuntimeError::ConstantRebound {
        name: name.to_string(),
    })
}

/// What the end of a function body gives: a value, or a tail call that runs in place of the
/// call of the body (ADR 031).
enum Flow {
    Value(Value),
    TailCall(TailCall),
}

/// A call to a function declared in flt, with its arguments already evaluated.
struct TailCall {
    function: Arc<NativeFunction>,
    args: Vec<Value>,
    keywords: Map,
}

/// The check of a call's result against the return type of the overload that ran.
struct ReturnCheck {
    function: Arc<NativeFunction>,
    /// The index of the overload in the function's definition
    overload: usize,
}

impl ReturnCheck {
    fn return_type(&self) -> &Type {
        &self.function.definition.overloads[self.overload].return_type
    }

    /// Checks `value` against the return type, and converts it to that type, as for an
    /// `Integer` result of a `-> Number` function.
    fn apply(&self, value: Value) -> Result<Value, Error> {
        let return_type = self.return_type();
        if return_type.accepts(&value) {
            Ok(return_type.coerce(value))
        } else {
            Err(Error::RuntimeError(RuntimeError::ReturnTypeMismatch {
                name: self.function.name().to_string(),
                expected: return_type.to_string(),
                found: value.type_of()?.to_string(),
            }))
        }
    }
}

/// The scope of a call to a function declared in flt: its parameters, and the variables its
/// body declares.
#[derive(Default)]
struct Frame {
    variables: HashMap<String, Value>,
    /// The types of variables declared with one, which includes every parameter
    declared_types: HashMap<String, Type>,
    /// The names declared with `const`
    constants: HashSet<String>,
}

impl Frame {
    /// Binds a parameter, whose value is already of `type`.
    fn bind(&mut self, name: &str, r#type: Type, value: Value) {
        self.declared_types.insert(name.to_string(), r#type);
        self.variables.insert(name.to_string(), value);
    }

    /// Declares a variable, as `let` does, or a constant, as `const` does if `constant` is true,
    /// replacing any earlier declaration and its type. Returns the value as it was bound,
    /// converted for `type`.
    fn declare(
        &mut self,
        name: &str,
        r#type: Option<Type>,
        value: Value,
        constant: bool,
    ) -> Result<Value, Error> {
        if self.constants.contains(name) {
            return Err(constant_rebound(name));
        }
        let value = match r#type {
            Some(r#type) => {
                let value = check_variable_type(name, &r#type, value)?;
                self.declared_types.insert(name.to_string(), r#type);
                value
            }
            None => {
                self.declared_types.remove(name);
                value
            }
        };
        self.variables.insert(name.to_string(), value.clone());
        if constant {
            self.constants.insert(name.to_string());
        }
        Ok(value)
    }

    /// Assigns a variable that is already bound, keeping to its declared type, if it has one.
    fn set(&mut self, name: &str, value: Value) -> Result<Value, Error> {
        if self.constants.contains(name) {
            return Err(constant_rebound(name));
        }
        let value = match self.declared_types.get(name) {
            Some(r#type) => check_variable_type(name, r#type, value)?,
            None => value,
        };
        self.variables.insert(name.to_string(), value.clone());
        Ok(value)
    }
}

/// The global scope is the scope that is available to all other scopes.
///
/// A name in it is a variable, a function, a built-in type, or a native type registered with
/// the runtime, never more than one: a variable can't use a function's name or a type's name,
/// and a function can't use a type's name or a variable's name.
#[derive(Default)]
pub(crate) struct GlobalScope {
    functions: HashMap<String, Arc<NativeFunction>>,
    variables: HashMap<String, Value>,
    /// The types of variables declared with one, e.g. `let n: Number = 1`
    declared_types: HashMap<String, Type>,
    /// The names of variables declared with `const`
    constants: HashSet<String>,
    /// The names of native types registered with the runtime, which hold the types themselves
    native_type_names: HashSet<String>,
}

impl GlobalScope {
    /// Check if the global scope has a function with the given name.
    pub(crate) fn has_function(&self, name: &str) -> bool {
        self.functions.contains_key(name)
    }

    /// Get a function from the global scope by name.
    pub(crate) fn get_function(&self, name: &str) -> Option<&Arc<NativeFunction>> {
        self.functions.get(name)
    }

    /// Register a native function in the global scope under its name, replacing any
    /// function already registered under that name, unless the name is a built-in type name,
    /// a native type's name, or is already bound as a variable.
    pub(crate) fn register_function(&mut self, function: NativeFunction) -> Result<(), Error> {
        let name = function.name();
        let reason = if Type::is_builtin_name(name) {
            ProtectedName::BuiltinType
        } else if self.native_type_names.contains(name) {
            ProtectedName::NativeType
        } else if self.variables.contains_key(name) {
            ProtectedName::Variable
        } else {
            self.functions.insert(name.to_string(), Arc::new(function));
            return Ok(());
        };
        Err(cannot_register("function", name, reason))
    }

    /// Sets the function under its name, replacing any function with that name. The caller has
    /// checked the name.
    pub(crate) fn set_function(&mut self, function: NativeFunction) {
        self.functions
            .insert(function.name().to_string(), Arc::new(function));
    }

    /// Check if the global scope has a variable with the given name.
    pub(crate) fn has_variable(&self, name: &str) -> bool {
        self.variables.contains_key(name)
    }

    /// Get a variable from the global scope by name.
    pub(crate) fn get_variable(&self, name: &str) -> Option<&Value> {
        self.variables.get(name)
    }

    /// Check that `name` can be bound as a variable: it isn't a built-in type name, a
    /// function's name or a native type's name.
    pub(crate) fn check_bindable(&self, name: &str) -> Result<(), Error> {
        let reason = if Type::is_builtin_name(name) {
            ProtectedName::BuiltinType
        } else if self.has_function(name) {
            ProtectedName::Function
        } else if self.native_type_names.contains(name) {
            ProtectedName::NativeType
        } else {
            return Ok(());
        };
        Err(Error::RuntimeError(RuntimeError::CannotBind {
            name: name.to_string(),
            reason,
        }))
    }

    /// Assign a variable in the global scope by name, as `name = value` does, unless the name is
    /// a built-in type name, a function's name or a native type's name, or the variable was
    /// declared with a type that doesn't accept `value`. Returns the value as it was bound,
    /// converted for the declared type.
    pub(crate) fn set_variable(&mut self, name: &str, value: Value) -> Result<Value, Error> {
        self.check_bindable(name)?;
        if self.is_constant(name) {
            return Err(constant_rebound(name));
        }
        let value = match self.declared_types.get(name) {
            Some(r#type) => check_variable_type(name, r#type, value)?,
            None => value,
        };
        self.variables.insert(name.to_string(), value.clone());
        Ok(value)
    }

    /// Whether `name` is a constant of the global scope.
    pub(crate) fn is_constant(&self, name: &str) -> bool {
        self.constants.contains(name)
    }

    /// Declare a variable in the global scope, as `let name = value` or
    /// `let name: type = value` does, replacing any earlier declaration and its type, unless the
    /// name is a built-in type name, a function's name or a native type's name, or `type`
    /// doesn't accept `value`. Returns the value as it was bound, converted for `type`.
    pub(crate) fn declare_variable(
        &mut self,
        name: &str,
        r#type: Option<Type>,
        value: Value,
        constant: bool,
    ) -> Result<Value, Error> {
        self.check_bindable(name)?;
        if self.is_constant(name) {
            return Err(constant_rebound(name));
        }
        let value = match r#type {
            Some(r#type) => {
                let value = check_variable_type(name, &r#type, value)?;
                self.declared_types.insert(name.to_string(), r#type);
                value
            }
            None => {
                self.declared_types.remove(name);
                value
            }
        };
        self.variables.insert(name.to_string(), value.clone());
        if constant {
            self.constants.insert(name.to_string());
        }
        Ok(value)
    }

    /// Declare `name` as a constant in the global scope with no declared type, as
    /// `Runtime::declare_constant` does, replacing a variable of that name, unless the name
    /// is a built-in type name, a function's name or a native type's name, or is already a
    /// constant.
    pub(crate) fn declare_constant(&mut self, name: &str, value: Value) -> Result<(), Error> {
        self.declare_variable(name, None, value, true).map(|_| ())
    }

    /// Remove a variable or constant, its declared type and its constant mark from the global
    /// scope by name, returning its previous value if bound.
    pub(crate) fn remove_binding(&mut self, name: &str) -> Option<Value> {
        self.declared_types.remove(name);
        self.constants.remove(name);
        self.variables.remove(name)
    }

    /// Records that `name` is a native type registered with the runtime, so it can't be bound
    /// as a variable or used for a function.
    pub(crate) fn protect_native_type_name(&mut self, name: &str) {
        self.native_type_names.insert(name.to_string());
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU64;
    use std::sync::atomic::Ordering;

    use std::str::FromStr;

    use bigdecimal::num_bigint::BigInt;

    use super::*;
    use crate::errors::ArgumentCount;
    use crate::parser::parse_statement;
    use crate::runtime::native::fixtures::Meters;
    use crate::runtime::native::NativeType;
    use crate::runtime::native::NativeTypeInfo;

    /// Evaluates a single expression statement in a fresh runtime.
    fn eval(expr: Expr) -> Value {
        SimpleRuntime::default()
            .eval_statement(&Statement::Expr(expr))
            .unwrap()
    }

    #[test]
    fn test_type_of_none() {
        assert_eq!(Value::None.type_of().unwrap(), Type::none());
    }

    #[test]
    fn test_none_value_display() {
        assert_eq!(Value::None.to_string(), "None");
    }

    #[test]
    fn test_if_without_else_evaluates_to_then_branch_when_true() {
        let expr = Expr::if_expr(Expr::literal_boolean(true), Expr::literal_integer(1), None);
        assert_eq!(eval(expr), Value::Number(BigDecimal::from(1)));
    }

    #[test]
    fn test_if_without_else_evaluates_to_none_when_false() {
        let expr = Expr::if_expr(Expr::literal_boolean(false), Expr::literal_integer(1), None);
        assert_eq!(eval(expr), Value::None);
    }

    #[test]
    fn test_typeof_if_without_else_is_none_when_false() {
        let expr = Expr::function_call(
            "typeof",
            vec![Expr::if_expr(
                Expr::literal_boolean(false),
                Expr::literal_integer(1),
                None,
            )],
        );
        assert_eq!(eval(expr), Value::Type(Type::none()));
    }

    #[test]
    fn test_none_value_equals_none_type() {
        let typeof_none = Expr::function_call("typeof", vec![Expr::literal_none()]);
        let expr = Expr::binary_expr(typeof_none.clone(), BinaryOp::Eq, Expr::literal_none());
        assert_eq!(eval(expr), Value::Boolean(true));

        let expr = Expr::binary_expr(Expr::literal_none(), BinaryOp::Eq, typeof_none);
        assert_eq!(eval(expr), Value::Boolean(true));
    }

    #[test]
    fn test_type_of_number() {
        assert_eq!(
            Value::Number(BigDecimal::from(42)).type_of().unwrap(),
            Type::number()
        );
    }

    #[test]
    fn test_type_of_integer() {
        assert_eq!(
            Value::Integer(BigInt::from(42)).type_of().unwrap(),
            Type::integer()
        );
    }

    #[test]
    fn test_integer_literal_evaluates_to_an_integer() {
        assert!(matches!(
            eval(Expr::literal_integer(42)),
            Value::Integer(n) if n == BigInt::from(42)
        ));
    }

    #[test]
    fn test_integer_display() {
        assert_eq!(Value::Integer(BigInt::from(42)).to_string(), "42");
        assert_eq!(Value::Integer(BigInt::from(-7)).to_string(), "-7");
    }

    #[test]
    fn test_whole_number_displays_with_a_decimal_point() {
        let number = |s: &str| Value::Number(BigDecimal::from_str(s).unwrap());
        assert_eq!(number("2").to_string(), "2.0");
        assert_eq!(number("2.0").to_string(), "2.0");
        assert_eq!(number("-0.0").to_string(), "0.0");
        assert_eq!(number("2.5").to_string(), "2.5");
        assert_eq!(number("2.50").to_string(), "2.50");
        assert_eq!(
            Value::Array(vec![number("1"), Value::Integer(BigInt::from(1))]).to_string(),
            "[1.0, 1]"
        );
    }

    #[test]
    fn test_integers_and_numbers_are_equal_by_value() {
        let one = Value::Integer(BigInt::from(1));
        let one_point_oh = Value::Number(BigDecimal::from_str("1.0").unwrap());
        assert_eq!(one, one_point_oh);
        assert_eq!(one_point_oh, one);
        assert_ne!(one, Value::Number(BigDecimal::from_str("1.5").unwrap()));
        assert_ne!(one, Value::String("1".into()));
        assert_eq!(
            Value::Array(vec![one.clone()]),
            Value::Array(vec![one_point_oh.clone()])
        );
        assert_eq!(
            Value::Map(Map::from([(MapKey::symbol("a"), one)])),
            Value::Map(Map::from([(MapKey::symbol("a"), one_point_oh)]))
        );
    }

    #[test]
    fn test_type_of_string() {
        assert_eq!(
            Value::String("hello".to_string()).type_of().unwrap(),
            Type::string()
        );
    }

    #[test]
    fn test_type_of_boolean() {
        assert_eq!(Value::Boolean(true).type_of().unwrap(), Type::boolean());
    }

    #[test]
    fn test_type_of_symbol() {
        assert_eq!(
            Value::Symbol("name".to_string()).type_of().unwrap(),
            Type::symbol()
        );
    }

    #[test]
    fn test_type_of_map() {
        assert_eq!(Value::Map(Map::new()).type_of().unwrap(), Type::map());
    }

    fn map_keys(value: &Value) -> Vec<MapKey> {
        match value {
            Value::Map(map) => map.keys().cloned().collect(),
            other => panic!("expected a map, got {other}"),
        }
    }

    fn symbols(names: &[&str]) -> Vec<MapKey> {
        names.iter().map(|name| MapKey::symbol(*name)).collect()
    }

    #[test]
    fn test_map_literal_keeps_source_order() {
        let mut runtime = SimpleRuntime::default();
        let value = runtime.eval("{z: 1, y: 2, x: 3}").unwrap();
        assert_eq!(map_keys(&value), symbols(&["z", "y", "x"]));
    }

    #[test]
    fn test_map_literal_duplicate_key_keeps_first_position_and_last_value() {
        let mut runtime = SimpleRuntime::default();
        let value = runtime.eval("{n: 1, m: 2, n: 3}").unwrap();
        assert_eq!(map_keys(&value), symbols(&["n", "m"]));
        assert_eq!(value.to_string(), "{n: 3, m: 2}");
    }

    #[test]
    fn test_map_literal_keys_are_symbols() {
        let mut runtime = SimpleRuntime::default();
        let value = runtime.eval(r#"{b: 1, "c d": 2}"#).unwrap();
        assert_eq!(map_keys(&value), symbols(&["b", "c d"]));
        assert_eq!(value, runtime.eval(r#"{"b": 1, "c d": 2}"#).unwrap());
    }

    #[test]
    fn test_bare_and_quoted_keys_are_the_same_key() {
        let mut runtime = SimpleRuntime::default();
        let value = runtime.eval(r#"{b: 1, "b": 2}"#).unwrap();
        assert_eq!(map_keys(&value), symbols(&["b"]));
        assert_eq!(value.to_string(), "{b: 2}");
    }

    #[test]
    fn test_symbol_and_string_keys_differ() {
        let map = Map::from([
            (MapKey::symbol("b"), integer(1)),
            (MapKey::string("b"), integer(2)),
        ]);
        assert_eq!(map.len(), 2);
        assert_eq!(Value::Map(map).to_string(), r#"{b: 1, "b" => 2}"#);
    }

    #[test]
    fn test_map_prints_keys_as_written() {
        let mut runtime = SimpleRuntime::default();
        let source = r#"{b: 1, "c d": 2, "_x": 3, "1x": 4}"#;
        assert_eq!(runtime.eval(source).unwrap().to_string(), source);
    }

    #[test]
    fn test_symbol_prints_quoted_when_not_a_bare_name() {
        let symbol = |name: &str| Value::Symbol(name.to_string()).to_string();
        assert_eq!(symbol("b"), ":b");
        assert_eq!(symbol("hello world"), r#":"hello world""#);
        assert_eq!(symbol("_x"), r#":"_x""#);
        assert_eq!(symbol(r#"say "hi""#), r#":"say \"hi\"""#);
    }

    #[test]
    fn test_map_key_to_value() {
        assert_eq!(
            Value::from(MapKey::symbol("b")),
            Value::Symbol("b".to_string())
        );
        assert_eq!(
            Value::from(MapKey::string("b")),
            Value::String("b".to_string())
        );
    }

    #[test]
    fn test_field_access_reads_symbol_key() {
        let mut runtime = SimpleRuntime::default();
        assert_eq!(runtime.eval(r#"{"b": 1}.b"#).unwrap(), integer(1));
        runtime
            .set_variable(
                "m",
                Value::Map(Map::from([(MapKey::string("b"), integer(1))])),
            )
            .unwrap();
        assert!(matches!(
            runtime.eval("m.b"),
            Err(Error::RuntimeError(RuntimeError::NoSuchField(field))) if field == "b"
        ));
    }

    #[test]
    fn test_map_displays_in_insertion_order() {
        let map = Map::from([
            (MapKey::symbol("b"), integer(1)),
            (MapKey::symbol("a"), integer(2)),
        ]);
        assert_eq!(Value::Map(map).to_string(), "{b: 1, a: 2}");
    }

    #[test]
    fn test_map_equality_ignores_order() {
        let ab = Map::from([
            (MapKey::symbol("a"), integer(1)),
            (MapKey::symbol("b"), integer(2)),
        ]);
        let ba = Map::from([
            (MapKey::symbol("b"), integer(2)),
            (MapKey::symbol("a"), integer(1)),
        ]);
        assert_eq!(Value::Map(ab), Value::Map(ba));
    }

    #[test]
    fn test_native_function_sees_rest_keywords_in_call_order() {
        let mut runtime = SimpleRuntime::default();
        runtime
            .register_function(NativeFunction::new(
                FunctionDefinition::new("keys", Type::array(), vec![]).rest_keywords(Type::any()),
                |args| {
                    Ok(Value::Array(
                        args.keywords().keys().cloned().map(Value::from).collect(),
                    ))
                },
            ))
            .unwrap();
        let value = runtime.eval("keys(z: 1, y: 2, x: 3)").unwrap();
        assert_eq!(value.to_string(), "[:z, :y, :x]");
    }

    #[test]
    fn test_keyword_arguments_are_not_a_positional_map() {
        let mut runtime = runtime_with_identity();
        assert_eq!(
            runtime.eval("identity({k: 1})").unwrap(),
            Value::Map(Map::from([(MapKey::symbol("k"), Value::from(1u64))]))
        );
        assert!(matches!(
            runtime.eval("identity(1, k: 2)"),
            Err(Error::RuntimeError(RuntimeError::UnexpectedKeywordArgument { name, key }))
                if name == "identity" && key == "k"
        ));
    }

    #[test]
    fn test_type_of_array() {
        assert_eq!(Value::Array(Vec::new()).type_of().unwrap(), Type::array());
    }

    #[test]
    fn test_type_of_type_is_type() {
        assert_eq!(
            Value::Type(Type::number()).type_of().unwrap(),
            Type::type_type()
        );
    }

    #[test]
    fn test_builtin_type_name_evaluates_to_type() {
        assert_eq!(eval(Expr::ident("Number")), Value::Type(Type::number()));
        assert_eq!(eval(Expr::ident("Type")), Value::Type(Type::type_type()));
    }

    #[test]
    fn test_typeof_equals_builtin_type_name() {
        let typeof_one = Expr::function_call("typeof", vec![Expr::literal_integer(1)]);
        let expr = Expr::binary_expr(typeof_one, BinaryOp::Eq, Expr::ident("Integer"));
        assert_eq!(eval(expr), Value::Boolean(true));
    }

    #[test]
    fn test_typeof_builtin_type_name_is_type() {
        let expr = Expr::function_call("typeof", vec![Expr::ident("Number")]);
        assert_eq!(eval(expr), Value::Type(Type::type_type()));
    }

    /// Asserts that `result` is the error for binding the protected name `name`.
    fn assert_cannot_bind<T: std::fmt::Debug>(
        result: Result<T, Error>,
        name: &str,
        reason: ProtectedName,
    ) {
        match result {
            Err(Error::RuntimeError(RuntimeError::CannotBind {
                name: found_name,
                reason: found_reason,
            })) => {
                assert_eq!(found_name, name);
                assert_eq!(found_reason, reason);
            }
            other => panic!("expected CannotBind for {name}, got {other:?}"),
        }
    }

    #[test]
    fn test_let_cannot_bind_builtin_type_name() {
        let mut runtime = SimpleRuntime::default();
        for name in [
            "None", "Boolean", "Number", "String", "Symbol", "Array", "Map", "Type", "Any",
        ] {
            let result =
                runtime.eval_statement(&Statement::declare(name, Expr::literal_integer(5)));
            assert_cannot_bind(result, name, ProtectedName::BuiltinType);
        }
        // The refused binding leaves the type in place
        let value = runtime
            .eval_statement(&Statement::Expr(Expr::ident("Number")))
            .unwrap();
        assert_eq!(value, Value::Type(Type::number()));
    }

    #[test]
    fn test_cannot_bind_error_message() {
        let mut runtime = runtime_with_identity();
        let error = runtime
            .eval_statement(&let_statement("Number", Expr::literal_integer(5)))
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "Runtime Error: Cannot bind Number: it's a built-in type"
        );
        let error = runtime
            .eval_statement(&let_statement("identity", Expr::literal_integer(5)))
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "Runtime Error: Cannot bind identity: it's a function"
        );
    }

    #[test]
    fn test_refused_binding_does_not_evaluate_its_value() {
        let calls = Arc::new(AtomicU64::new(0));
        let counter = Arc::clone(&calls);
        let mut runtime = SimpleRuntime::default();
        runtime
            .register_function(NativeFunction::new(
                FunctionDefinition::new("tick", Type::number(), vec![]),
                move |_args| {
                    counter.fetch_add(1, Ordering::SeqCst);
                    Ok(Value::Number(BigDecimal::from(1)))
                },
            ))
            .unwrap();
        let result = runtime.eval_statement(&let_statement(
            "Number",
            Expr::function_call("tick", vec![]),
        ));
        assert_cannot_bind(result, "Number", ProtectedName::BuiltinType);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn test_set_variable_refuses_protected_names() {
        let mut runtime = runtime_with_identity();
        runtime.register_native_type::<Meters>().unwrap();
        let runtime: &mut dyn Runtime = &mut runtime;
        for (name, reason) in [
            ("Number", ProtectedName::BuiltinType),
            ("typeof", ProtectedName::Function),
            ("identity", ProtectedName::Function),
            ("Meters", ProtectedName::NativeType),
        ] {
            assert_cannot_bind(runtime.set_variable(name, Value::None), name, reason);
            assert_cannot_bind(runtime.check_bindable(name), name, reason);
            assert_eq!(runtime.get_variable(name), None);
        }
        assert!(runtime.check_bindable("x").is_ok());
        assert!(runtime.set_variable("x", Value::None).is_ok());
        assert_eq!(runtime.get_variable("x"), Some(Value::None));
    }

    #[test]
    fn test_scope_without_builtins_protects_only_type_names() {
        let mut scope = GlobalScope::default();
        assert_cannot_bind(
            scope.set_variable("Number", Value::None),
            "Number",
            ProtectedName::BuiltinType,
        );
        assert!(scope.set_variable("typeof", Value::None).is_ok());
    }

    #[test]
    fn test_any_is_unbound() {
        let result = SimpleRuntime::default().eval_statement(&Statement::Expr(Expr::ident("Any")));
        assert!(matches!(
            result,
            Err(Error::RuntimeError(RuntimeError::UnboundIdentifier(name))) if name == "Any"
        ));
    }

    #[test]
    fn test_typeof_signature() {
        let runtime = SimpleRuntime::default();
        let function = runtime
            .get_function("typeof")
            .expect("typeof should be registered in the global scope");
        let definition = &function.definition;
        assert_eq!(definition.overloads[0].return_type, Type::type_type());
        assert_eq!(definition.overloads[0].arguments[0].r#type, Type::any());
    }

    #[test]
    fn test_value_type_display() {
        assert_eq!(Value::Type(Type::number()).to_string(), "Number");
        assert_eq!(
            Value::Type(Type::option(Type::string())).to_string(),
            "Option<String>"
        );
        assert_eq!(
            Value::Type(Type::union(Type::number(), Type::none())).to_string(),
            "Number | None"
        );
    }

    /// Calls the registered built-in `typeof` with `value`
    fn call_typeof(value: Value) -> Result<Value, Error> {
        SimpleRuntime::default()
            .get_function("typeof")
            .expect("typeof is a built-in")
            .call(&[value])
    }

    #[test]
    fn test_builtin_typeof_returns_type() {
        let result = call_typeof(Value::Number(BigDecimal::from(42))).unwrap();
        assert_eq!(result, Value::Type(Type::number()));
    }

    #[test]
    fn test_builtin_println_returns_none() {
        let result = SimpleRuntime::default()
            .get_function("println")
            .expect("println is a built-in")
            .call(&[Value::String("hi".into())])
            .unwrap();
        assert_eq!(result, Value::None);
    }

    #[test]
    fn test_builtin_println_has_a_type() {
        let mut runtime = SimpleRuntime::default();
        let value = runtime.eval("typeof(println)").unwrap();
        assert_eq!(value.to_string(), "fn(String) -> None");
    }

    #[test]
    fn test_builtin_println_takes_only_a_string() {
        let result = SimpleRuntime::default().eval("println(1)");
        assert!(matches!(
            result,
            Err(Error::RuntimeError(
                RuntimeError::ArgumentTypeMismatch { .. }
            ))
        ));
    }

    #[test]
    fn test_builtin_typeof_none() {
        let result = call_typeof(Value::None).unwrap();
        assert_eq!(result, Value::Type(Type::none()));
    }

    #[test]
    fn test_typeof_arity_checked_by_runtime() {
        let result = SimpleRuntime::default().eval_statement(&call("typeof", vec![]));
        assert!(matches!(
            result,
            Err(Error::RuntimeError(RuntimeError::ArgumentCountMismatch {
                expected,
                found: 0,
                ..
            })) if expected.counts() == [ArgumentCount::Exactly(1)]
        ));
    }

    #[test]
    fn test_typeof_registered_in_global_scope() {
        let runtime = SimpleRuntime::default();
        assert!(runtime.get_function("typeof").is_some());
    }

    #[test]
    fn test_typeof_evaluates_to_function_value() {
        let value = eval(Expr::ident("typeof"));
        assert!(matches!(&value, Value::Function(function) if function.name() == "typeof"));
        assert_eq!(value.to_string(), "<fn typeof>");
    }

    #[test]
    fn test_typeof_of_typeof() {
        let value = eval(Expr::function_call("typeof", vec![Expr::ident("typeof")]));
        assert!(matches!(&value, Value::Type(Type::Function(_))));
        assert_eq!(value.to_string(), "const fn(Any) -> Type");
    }

    #[test]
    fn test_call_typeof_through_another_name() {
        let mut runtime = SimpleRuntime::default();
        runtime
            .eval_statement(&let_statement("t", Expr::ident("typeof")))
            .unwrap();
        let value = runtime
            .eval_statement(&call("t", vec![Expr::literal_integer(42)]))
            .unwrap();
        assert_eq!(value, Value::Type(Type::integer()));
    }

    #[test]
    fn test_host_function_replaces_typeof() {
        let mut runtime = SimpleRuntime::default();
        runtime
            .register_function(NativeFunction::new(
                FunctionDefinition::new(
                    "typeof",
                    Type::string(),
                    vec![Argument::new("v", Type::any())],
                ),
                |_args| Ok(Value::String("mine".to_string())),
            ))
            .unwrap();
        let value = runtime
            .eval_statement(&call("typeof", vec![Expr::literal_integer(1)]))
            .unwrap();
        assert_eq!(value, Value::String("mine".to_string()));
        let function = runtime.get_function("typeof").unwrap();
        assert_eq!(function.r#type().to_string(), "fn(Any) -> String");
        // The replacement is a function too, so its name is still protected
        let result = runtime.eval_statement(&let_statement("typeof", Expr::literal_integer(1)));
        assert_cannot_bind(result, "typeof", ProtectedName::Function);
    }

    /// A fresh runtime with a native `identity` function of type `fn(Any) -> Any`.
    fn runtime_with_identity() -> SimpleRuntime {
        let mut runtime = SimpleRuntime::default();
        runtime
            .register_function(NativeFunction::new(
                FunctionDefinition::new(
                    "identity",
                    Type::any(),
                    vec![Argument::new("v", Type::any())],
                ),
                |args| Ok(args.get::<&Value>("v")?.clone()),
            ))
            .unwrap();
        runtime
    }

    fn let_statement(name: &str, expr: Expr) -> Statement {
        Statement::declare(name, expr)
    }

    fn call(name: &str, args: Vec<Expr>) -> Statement {
        Statement::Expr(Expr::function_call(name, args))
    }

    #[test]
    fn test_registered_function_evaluates_to_function_value() {
        let mut runtime = runtime_with_identity();
        let value = runtime
            .eval_statement(&Statement::Expr(Expr::ident("identity")))
            .unwrap();
        assert!(matches!(&value, Value::Function(function) if function.name() == "identity"));
        assert_eq!(value.to_string(), "<fn identity>");
        assert_eq!(value.type_of().unwrap().to_string(), "fn(Any) -> Any");
    }

    #[test]
    fn test_call_registered_function() {
        let mut runtime = runtime_with_identity();
        let value = runtime
            .eval_statement(&call("identity", vec![Expr::literal_integer(42)]))
            .unwrap();
        assert_eq!(value, Value::Number(BigDecimal::from(42)));
    }

    #[test]
    fn test_call_function_through_another_name() {
        let mut runtime = runtime_with_identity();
        runtime
            .eval_statement(&let_statement("f", Expr::ident("identity")))
            .unwrap();
        let value = runtime
            .eval_statement(&call("f", vec![Expr::literal_boolean(true)]))
            .unwrap();
        assert_eq!(value, Value::Boolean(true));
    }

    #[test]
    fn test_function_value_equals_itself() {
        let mut runtime = runtime_with_identity();
        let a = runtime
            .eval_statement(&Statement::Expr(Expr::ident("identity")))
            .unwrap();
        let b = runtime
            .eval_statement(&Statement::Expr(Expr::ident("identity")))
            .unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn test_let_cannot_bind_host_function() {
        let mut runtime = runtime_with_identity();
        let result = runtime.eval_statement(&let_statement("identity", Expr::literal_integer(1)));
        assert_cannot_bind(result, "identity", ProtectedName::Function);
        let value = runtime
            .eval_statement(&Statement::Expr(Expr::ident("identity")))
            .unwrap();
        assert!(matches!(value, Value::Function(_)));
    }

    /// Asserts that `result` is the error for registering a `kind` under `name`, which is
    /// already in use.
    fn assert_cannot_register(
        result: Result<(), Error>,
        kind: &str,
        name: &str,
        reason: ProtectedName,
    ) {
        match result {
            Err(Error::RuntimeError(RuntimeError::CannotRegister {
                kind: found_kind,
                name: found_name,
                reason: found_reason,
            })) => {
                assert_eq!(found_kind, kind);
                assert_eq!(found_name, name);
                assert_eq!(found_reason, reason);
            }
            other => panic!("expected CannotRegister for {kind} {name}, got {other:?}"),
        }
    }

    /// A native function named `name`, of type `fn() -> Number`
    fn zero_function(name: &str) -> NativeFunction {
        NativeFunction::new(
            FunctionDefinition::new(name, Type::number(), vec![]),
            |_args| Ok(Value::Number(BigDecimal::from(0))),
        )
    }

    #[test]
    fn test_register_function_refuses_builtin_type_name() {
        let mut runtime = SimpleRuntime::default();
        assert_cannot_register(
            runtime.register_function(zero_function("Number")),
            "function",
            "Number",
            ProtectedName::BuiltinType,
        );
        assert!(runtime.get_function("Number").is_none());
    }

    #[test]
    fn test_register_function_refuses_variable_name() {
        let mut runtime = SimpleRuntime::default();
        runtime.eval("let x = 1").unwrap();
        assert_cannot_register(
            runtime.register_function(zero_function("x")),
            "function",
            "x",
            ProtectedName::Variable,
        );
        assert_eq!(runtime.get_variable("x"), Some(integer(1)));
    }

    #[test]
    fn test_register_function_replaces_a_function() {
        let mut runtime = SimpleRuntime::default();
        runtime.register_function(zero_function("zero")).unwrap();
        assert!(runtime.register_function(zero_function("zero")).is_ok());
    }

    #[test]
    fn test_cannot_register_error_message() {
        let mut runtime = runtime_with_meters();
        let error = runtime
            .register_function(zero_function("Meters"))
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "Runtime Error: Cannot register function Meters: it's a native type"
        );
        let error = runtime.register_native_type::<Meters>().unwrap_err();
        assert_eq!(
            error.to_string(),
            "Runtime Error: Cannot register native type Meters: it's a native type"
        );
    }

    #[test]
    fn test_call_checks_arity() {
        let mut runtime = runtime_with_identity();
        let result = runtime.eval_statement(&call(
            "identity",
            vec![Expr::literal_integer(1), Expr::literal_integer(2)],
        ));
        assert!(matches!(
            result,
            Err(Error::RuntimeError(RuntimeError::ArgumentCountMismatch { name, expected, found: 2 }))
                if name == "identity" && expected.counts() == [ArgumentCount::Exactly(1)]
        ));
    }

    #[test]
    fn test_call_non_function_is_not_callable() {
        let mut runtime = SimpleRuntime::default();
        runtime
            .eval_statement(&let_statement("x", Expr::literal_integer(1)))
            .unwrap();
        let result = runtime.eval_statement(&call("x", vec![Expr::literal_integer(2)]));
        assert!(matches!(
            result,
            Err(Error::RuntimeError(RuntimeError::NotCallable(name))) if name == "x"
        ));
    }

    #[test]
    fn test_call_builtin_type_name_is_not_callable() {
        let result = SimpleRuntime::default().eval_statement(&call("Number", vec![]));
        assert!(matches!(
            result,
            Err(Error::RuntimeError(RuntimeError::NotCallable(name))) if name == "Number"
        ));
    }

    #[test]
    fn test_call_unknown_function_is_undefined() {
        let result = SimpleRuntime::default().eval_statement(&call("nope", vec![]));
        assert!(matches!(
            result,
            Err(Error::RuntimeError(RuntimeError::UndefinedFunction(name))) if name == "nope"
        ));
    }

    /// A fresh runtime with `identity`, a native `sub(a, b)` returning `a - b`, a native
    /// `args(a, b, c)` returning its arguments as an array, and a native `next()` returning
    /// 1, 2, 3, ... on successive calls.
    fn runtime_for_pipes() -> SimpleRuntime {
        let mut runtime = runtime_with_identity();
        runtime
            .register_function(NativeFunction::new(
                FunctionDefinition::new(
                    "sub",
                    Type::integer(),
                    vec![Argument::integer("a"), Argument::integer("b")],
                ),
                |args| {
                    SimpleRuntime::arithmetic(
                        args.get("a")?,
                        args.get("b")?,
                        |a, b| a - b,
                        |a, b| a - b,
                    )
                },
            ))
            .unwrap();
        runtime
            .register_function(NativeFunction::new(
                FunctionDefinition::new(
                    "args",
                    Type::array(),
                    vec![
                        Argument::new("a", Type::any()),
                        Argument::new("b", Type::any()),
                        Argument::new("c", Type::any()),
                    ],
                ),
                |args| Ok(Value::Array(args.positional().to_vec())),
            ))
            .unwrap();
        // kwargs(a, b, **rest) returns [a, b, rest]
        runtime
            .register_function(NativeFunction::new(
                FunctionDefinition::new(
                    "kwargs",
                    Type::array(),
                    vec![
                        Argument::new("a", Type::any()),
                        Argument::new("b", Type::any()),
                    ],
                )
                .rest_keywords(Type::any()),
                |args| {
                    let mut values = args.positional().to_vec();
                    values.push(Value::Map(args.keywords().clone()));
                    Ok(Value::Array(values))
                },
            ))
            .unwrap();
        let calls = Arc::new(AtomicU64::new(0));
        runtime
            .register_function(NativeFunction::new(
                FunctionDefinition::new("next", Type::integer(), vec![]),
                move |_args| Ok(Value::from(calls.fetch_add(1, Ordering::SeqCst) + 1)),
            ))
            .unwrap();
        runtime
    }

    /// `f 1`, `f(1)`, `1 |> f` and `1 |> f()` all evaluate as `f(1)`, for native and
    /// built-in functions alike.
    #[test]
    fn test_call_and_pipe_forms_are_equivalent() {
        for (name, expected) in [
            ("identity", integer(1)),
            ("typeof", Value::Type(Type::integer())),
        ] {
            for form in [
                format!("{name} 1"),
                format!("{name}(1)"),
                format!("1 |> {name}"),
                format!("1 |> {name}()"),
            ] {
                let mut runtime = runtime_for_pipes();
                assert_eq!(
                    runtime.eval(&form).unwrap(),
                    expected,
                    "evaluating {form:?}"
                );
            }
        }
        // with more arguments, and through another name
        let mut runtime = runtime_for_pipes();
        for form in ["sub 10, 3", "sub(10, 3)", "10 |> sub(3)"] {
            assert_eq!(runtime.eval(form).unwrap(), integer(7));
        }
        runtime.eval("let g = identity").unwrap();
        for form in ["g 1", "g(1)", "1 |> g", "1 |> g()"] {
            assert_eq!(runtime.eval(form).unwrap(), integer(1));
        }
    }

    #[test]
    fn test_pipe_passes_left_side_as_first_argument() {
        let mut runtime = runtime_for_pipes();
        assert_eq!(runtime.eval("10 |> sub(3)").unwrap(), integer(7));
    }

    #[test]
    fn test_pipe_into_bare_name() {
        let mut runtime = runtime_for_pipes();
        assert_eq!(
            runtime.eval("1 |> typeof").unwrap(),
            Value::Type(Type::integer())
        );
        assert_eq!(
            runtime.eval("let g = identity; 42 |> g").unwrap(),
            integer(42)
        );
    }

    #[test]
    fn test_pipe_passes_piped_value_positionally() {
        let mut runtime = runtime_for_pipes();
        let value = runtime.eval("1 |> kwargs(2, k: 3)").unwrap();
        assert_eq!(
            value,
            Value::Array(vec![
                integer(1),
                integer(2),
                Value::Map(Map::from([(MapKey::symbol("k"), integer(3))])),
            ])
        );
    }

    /// The piped value, then positional arguments, then keyword values, each left to right
    #[test]
    fn test_keyword_values_are_evaluated_after_positional_arguments() {
        let mut runtime = runtime_for_pipes();
        let value = runtime
            .eval("next() |> kwargs(next(), b: next(), a: next())")
            .unwrap();
        assert_eq!(
            value,
            Value::Array(vec![
                integer(1),
                integer(2),
                Value::Map(Map::from([
                    (MapKey::symbol("b"), integer(3)),
                    (MapKey::symbol("a"), integer(4)),
                ])),
            ])
        );
    }

    #[test]
    fn test_pipe_chain_passes_previous_result_first() {
        let mut runtime = runtime_for_pipes();
        // sub(sub(10, 3), 2)
        assert_eq!(runtime.eval("10 |> sub(3) |> sub(2)").unwrap(), integer(5));
        // sub(identity(10), 1)
        assert_eq!(
            runtime.eval("10 |> identity |> sub(1)").unwrap(),
            integer(9)
        );
    }

    #[test]
    fn test_pipe_evaluates_left_side_first() {
        let mut runtime = runtime_for_pipes();
        // sub(1, 2), not sub(2, 1)
        assert_eq!(runtime.eval("next() |> sub(next())").unwrap(), integer(-1));
    }

    #[test]
    fn test_pipe_right_side_is_not_evaluated_on_its_own() {
        let mut runtime = runtime_for_pipes();
        assert!(runtime.eval("typeof()").is_err());
        assert_eq!(
            runtime.eval("1 |> typeof()").unwrap(),
            Value::Type(Type::integer())
        );
    }

    #[test]
    fn test_pipe_argument_count_includes_piped_value() {
        let mut runtime = runtime_for_pipes();
        let result = runtime.eval("1 |> typeof(2)");
        assert!(matches!(
            result,
            Err(Error::RuntimeError(RuntimeError::ArgumentCountMismatch { name, expected, found: 2 }))
                if name == "typeof" && expected.counts() == [ArgumentCount::Exactly(1)]
        ));
    }

    #[test]
    fn test_pipe_into_type_name_is_not_callable() {
        let mut runtime = runtime_for_pipes();
        let result = runtime.eval("1 |> Number");
        assert!(matches!(
            result,
            Err(Error::RuntimeError(RuntimeError::NotCallable(name))) if name == "Number"
        ));
    }

    #[test]
    fn test_pipe_into_unknown_function_is_undefined() {
        let mut runtime = runtime_for_pipes();
        let result = runtime.eval("1 |> nope()");
        assert!(matches!(
            result,
            Err(Error::RuntimeError(RuntimeError::UndefinedFunction(name))) if name == "nope"
        ));
    }

    #[test]
    fn test_pipe_into_non_call_is_invalid() {
        let mut runtime = runtime_for_pipes();
        let result = runtime.eval("1 |> 2");
        assert!(matches!(
            result,
            Err(Error::RuntimeError(RuntimeError::InvalidPipeTarget(target))) if target == "2"
        ));
        let result = runtime.eval("10 |> sub(3) * 2");
        assert!(matches!(
            result,
            Err(Error::RuntimeError(RuntimeError::InvalidPipeTarget(target))) if target == "sub(3) * 2"
        ));
    }

    #[test]
    fn test_pipe_groups_with_other_operators() {
        let mut runtime = runtime_for_pipes();
        assert_eq!(
            runtime.eval("1 |> typeof == Integer").unwrap(),
            Value::Boolean(true)
        );
        assert_eq!(runtime.eval("1 + 1 |> sub(2)").unwrap(), integer(0));
        assert_eq!(runtime.eval("1 + 2 == 3").unwrap(), Value::Boolean(true));
        assert_eq!(
            runtime.eval(r#""a" <> "b" == "ab""#).unwrap(),
            Value::Boolean(true)
        );
    }

    #[test]
    fn test_let_cannot_bind_builtin_function() {
        let mut runtime = SimpleRuntime::default();
        let result = runtime.eval_statement(&let_statement("typeof", Expr::literal_integer(1)));
        assert_cannot_bind(result, "typeof", ProtectedName::Function);
        let value = runtime
            .eval_statement(&call("typeof", vec![Expr::literal_integer(2)]))
            .unwrap();
        assert_eq!(value, Value::Type(Type::integer()));
    }

    /// A fresh runtime with the native type `Meters` registered, and a native
    /// `meters(n: Number) -> Meters`.
    fn runtime_with_meters() -> SimpleRuntime {
        let mut runtime = SimpleRuntime::default();
        runtime.register_native_type::<Meters>().unwrap();
        runtime.register_function(meters_function()).unwrap();
        runtime
    }

    /// A native `meters(n: Number) -> Meters`
    fn meters_function() -> NativeFunction {
        NativeFunction::new(
            FunctionDefinition::new(
                "meters",
                Type::native::<Meters>(),
                vec![Argument::number("n")],
            ),
            |args| Ok(Value::native(Meters(args.get("n")?))),
        )
    }

    #[test]
    fn test_register_function_on_runtime() {
        let runtime = runtime_with_meters();
        let function = runtime.get_function("meters").unwrap();
        assert_eq!(function.r#type().to_string(), "fn(Number) -> Meters");
    }

    #[test]
    fn test_register_function_refuses_native_type_name() {
        let mut runtime = runtime_with_meters();
        assert_cannot_register(
            runtime.register_function(zero_function("Meters")),
            "function",
            "Meters",
            ProtectedName::NativeType,
        );
        assert!(runtime.get_function("Meters").is_none());
    }

    #[test]
    fn test_native_type_name_evaluates_to_type() {
        let mut runtime = runtime_with_meters();
        let value = runtime
            .eval_statement(&Statement::Expr(Expr::ident("Meters")))
            .unwrap();
        assert_eq!(value, Value::Type(Type::native::<Meters>()));
        assert_eq!(value.type_of().unwrap(), Type::type_type());
    }

    #[test]
    fn test_get_native_type() {
        let runtime = runtime_with_meters();
        assert_eq!(
            runtime.get_native_type("Meters"),
            Some(NativeTypeInfo::of::<Meters>())
        );
        assert_eq!(runtime.get_native_type("Seconds"), None);
    }

    #[test]
    fn test_unregistered_native_type_name_is_unbound() {
        let result =
            SimpleRuntime::default().eval_statement(&Statement::Expr(Expr::ident("Meters")));
        assert!(matches!(
            result,
            Err(Error::RuntimeError(RuntimeError::UnboundIdentifier(name))) if name == "Meters"
        ));
    }

    #[test]
    fn test_native_values_through_flt() {
        let mut runtime = runtime_with_meters();
        let cases = [
            ("meters(5)", "5m"),
            ("typeof(meters(5))", "Meters"),
            ("typeof(meters(5)) == Meters", "true"),
            ("typeof(meters)", "fn(Number) -> Meters"),
            ("let m = meters(5); m == m", "true"),
            ("meters(5) == meters(5)", "true"),
            ("meters(5) == meters(6)", "false"),
            ("meters(5) != meters(6)", "true"),
            ("meters(5) == 5", "false"),
            ("\"m: \" <> meters(5)", "\"m: \""),
        ];
        for (input, expected) in cases {
            let value = runtime.eval(input).unwrap();
            assert_eq!(value.to_string(), expected, "for {input}");
        }
    }

    #[test]
    fn test_native_values_cannot_be_ordered() {
        let mut runtime = runtime_with_meters();
        let result = runtime.eval("meters(5) < meters(6)");
        assert!(matches!(
            result,
            Err(Error::RuntimeError(RuntimeError::InvalidOperandType))
        ));
    }

    #[test]
    fn test_native_type_name_is_not_callable() {
        let result =
            runtime_with_meters().eval_statement(&call("Meters", vec![Expr::literal_integer(5)]));
        assert!(matches!(
            result,
            Err(Error::RuntimeError(RuntimeError::NotCallable(name))) if name == "Meters"
        ));
    }

    #[test]
    fn test_field_access_on_native_value_is_invalid() {
        let mut runtime = runtime_with_meters();
        let result = runtime.eval("meters(5).n");
        assert!(matches!(
            result,
            Err(Error::RuntimeError(RuntimeError::InvalidOperandType))
        ));
    }

    #[test]
    fn test_native_type_name_cannot_be_bound() {
        let mut runtime = runtime_with_meters();
        let result = runtime.eval_statement(&let_statement("Meters", Expr::literal_integer(1)));
        assert_cannot_bind(result, "Meters", ProtectedName::NativeType);
        assert_cannot_bind(
            runtime.set_variable("Meters", Value::None),
            "Meters",
            ProtectedName::NativeType,
        );
        let error = runtime
            .eval_statement(&let_statement("Meters", Expr::literal_integer(1)))
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "Runtime Error: Cannot bind Meters: it's a native type"
        );
    }

    /// A native type named like a built-in type, for the registration errors.
    #[derive(PartialEq)]
    struct FakeNumber;

    impl fmt::Display for FakeNumber {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "fake")
        }
    }

    impl NativeType for FakeNumber {
        const NAME: &'static str = "Number";
    }

    /// A native type named like the built-in `typeof` function.
    #[derive(PartialEq)]
    struct FakeTypeof;

    impl fmt::Display for FakeTypeof {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "fake")
        }
    }

    impl NativeType for FakeTypeof {
        const NAME: &'static str = "typeof";
    }

    /// A second Rust type that uses `Meters`' name.
    #[derive(PartialEq)]
    struct OtherMeters;

    impl fmt::Display for OtherMeters {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "other")
        }
    }

    impl NativeType for OtherMeters {
        const NAME: &'static str = "Meters";
    }

    #[test]
    fn test_register_native_type_refuses_builtin_type_name() {
        let mut runtime = SimpleRuntime::default();
        assert_cannot_register(
            runtime.register_native_type::<FakeNumber>(),
            "native type",
            "Number",
            ProtectedName::BuiltinType,
        );
    }

    #[test]
    fn test_register_native_type_refuses_function_name() {
        let mut runtime = SimpleRuntime::default();
        assert_cannot_register(
            runtime.register_native_type::<FakeTypeof>(),
            "native type",
            "typeof",
            ProtectedName::Function,
        );
        assert_eq!(runtime.get_native_type("typeof"), None);
    }

    #[test]
    fn test_register_native_type_refuses_variable_name() {
        let mut runtime = SimpleRuntime::default();
        runtime.eval("let Meters = 1").unwrap();
        assert_cannot_register(
            runtime.register_native_type::<Meters>(),
            "native type",
            "Meters",
            ProtectedName::Variable,
        );
        assert_eq!(runtime.get_native_type("Meters"), None);
    }

    #[test]
    fn test_register_native_type_refuses_one_registered_twice() {
        let mut runtime = runtime_with_meters();
        assert_cannot_register(
            runtime.register_native_type::<Meters>(),
            "native type",
            "Meters",
            ProtectedName::NativeType,
        );
    }

    #[test]
    fn test_register_native_type_refuses_another_types_name() {
        let mut runtime = runtime_with_meters();
        assert_cannot_register(
            runtime.register_native_type::<OtherMeters>(),
            "native type",
            "Meters",
            ProtectedName::NativeType,
        );
        // The first type registered under the name keeps it
        assert_eq!(
            runtime.get_native_type("Meters"),
            Some(NativeTypeInfo::of::<Meters>())
        );
    }

    #[test]
    fn test_value_from_rust_integers_is_an_integer() {
        assert!(matches!(Value::from(3usize), Value::Integer(n) if n == BigInt::from(3)));
        assert!(matches!(Value::from(3u64), Value::Integer(n) if n == BigInt::from(3)));
        assert!(matches!(Value::from(-3i64), Value::Integer(n) if n == BigInt::from(-3)));
        assert_eq!(Value::from(u64::MAX).to_string(), u64::MAX.to_string());
        assert!(matches!(
            Value::from(BigInt::from(7)),
            Value::Integer(n) if n == BigInt::from(7)
        ));
    }

    #[test]
    fn test_value_from_big_decimal_is_a_number() {
        assert!(matches!(
            Value::from(BigDecimal::from_str("2.5").unwrap()),
            Value::Number(_)
        ));
    }

    fn decimal(s: &str) -> Value {
        Value::Number(BigDecimal::from_str(s).unwrap())
    }

    fn integer(n: i64) -> Value {
        Value::Integer(BigInt::from(n))
    }

    #[test]
    fn test_try_from_value_for_rust_numbers_from_integers() {
        assert_eq!(i32::try_from(&integer(-5)).unwrap(), -5);
        assert_eq!(i64::try_from(&integer(-5)).unwrap(), -5);
        assert_eq!(u32::try_from(&integer(5)).unwrap(), 5);
        assert_eq!(u64::try_from(&Value::from(u64::MAX)).unwrap(), u64::MAX);
        assert_eq!(usize::try_from(&integer(5)).unwrap(), 5);
        assert_eq!(f64::try_from(&integer(5)).unwrap(), 5.0);
    }

    #[test]
    fn test_try_from_value_rejects_integers_that_dont_fit() {
        assert_cannot_convert(u32::try_from(&integer(-1)), "-1", "u32");
        assert_cannot_convert(usize::try_from(&integer(-1)), "-1", "usize");
        assert_cannot_convert(u32::try_from(&integer(5_000_000_000)), "5000000000", "u32");
        let huge =
            Value::Integer(BigInt::from_str("340282366920938463463374607431768211456").unwrap());
        assert_cannot_convert(
            u64::try_from(&huge),
            "340282366920938463463374607431768211456",
            "u64",
        );
        assert_eq!(
            usize::try_from(&integer(-1)).unwrap_err().to_string(),
            "Runtime Error: Cannot convert -1 to usize"
        );
    }

    #[test]
    fn test_try_from_value_for_rust_numbers() {
        assert_eq!(i32::try_from(&integer(-5)).unwrap(), -5);
        assert_eq!(i64::try_from(&integer(-5)).unwrap(), -5);
        assert_eq!(u32::try_from(&integer(5)).unwrap(), 5);
        assert_eq!(
            u64::try_from(&decimal("18446744073709551615")).unwrap(),
            u64::MAX
        );
        assert_eq!(usize::try_from(&integer(5)).unwrap(), 5);
        assert_eq!(f64::try_from(&decimal("2.5")).unwrap(), 2.5);
        assert_eq!(f64::try_from(&integer(5)).unwrap(), 5.0);
    }

    /// Asserts that `result` is the error for converting `number` to the Rust type `target`.
    fn assert_cannot_convert<T: std::fmt::Debug>(
        result: Result<T, Error>,
        number: &str,
        target: &str,
    ) {
        match result {
            Err(Error::RuntimeError(RuntimeError::CannotConvert {
                number: found_number,
                target: found_target,
            })) => {
                assert_eq!(found_number, number);
                assert_eq!(found_target, target);
            }
            other => panic!("expected CannotConvert for {number} to {target}, got {other:?}"),
        }
    }

    #[test]
    fn test_try_from_value_rejects_numbers_that_dont_fit() {
        assert_cannot_convert(i32::try_from(&decimal("2.5")), "2.5", "i32");
        assert_cannot_convert(i64::try_from(&decimal("2.5")), "2.5", "i64");
        assert_cannot_convert(u32::try_from(&integer(-1)), "-1", "u32");
        assert_cannot_convert(u64::try_from(&integer(-1)), "-1", "u64");
        assert_cannot_convert(usize::try_from(&integer(-1)), "-1", "usize");
        assert_cannot_convert(i32::try_from(&integer(3_000_000_000)), "3000000000", "i32");
        assert_cannot_convert(
            i64::try_from(&decimal("1e30")),
            &decimal("1e30").to_string(),
            "i64",
        );
        assert_eq!(
            u32::try_from(&integer(-1)).unwrap_err().to_string(),
            "Runtime Error: Cannot convert -1 to u32"
        );
    }

    #[test]
    fn test_try_from_value_rejects_non_numbers() {
        let error = i32::try_from(&Value::String("5".to_string())).unwrap_err();
        assert!(matches!(
            &error,
            Error::RuntimeError(RuntimeError::UnexpectedType { expected, found })
                if expected == "Number" && found == "String"
        ));
        assert_eq!(
            error.to_string(),
            "Runtime Error: Expected Number, found String"
        );
        assert!(f64::try_from(&Value::Boolean(true)).is_err());
        assert!(usize::try_from(&Value::native(Meters(5))).is_err());
    }

    // The `Runtime` trait

    /// Registers the native type `Meters` and `meters` through the trait alone, as a host
    /// holding a `dyn Runtime` would.
    fn install_meters(runtime: &mut dyn Runtime) {
        runtime
            .register_native_type_info(NativeTypeInfo::of::<Meters>())
            .unwrap();
        runtime.register_function(meters_function()).unwrap();
    }

    #[test]
    fn test_eval_returns_the_last_statements_value() {
        let mut runtime = SimpleRuntime::default();
        assert_eq!(
            runtime.eval("let a = 1; let b = a + 1; b").unwrap(),
            integer(2)
        );
        assert_eq!(
            runtime.eval("let c = 3\nlet d = c * 2\nd").unwrap(),
            integer(6)
        );
        // Bindings persist from one call to the next
        assert_eq!(runtime.eval("a + d").unwrap(), integer(7));
    }

    #[test]
    fn test_eval_of_empty_source_is_none() {
        let mut runtime = SimpleRuntime::default();
        for source in ["", "  \n ", "# only a comment", "# one\n# two\n"] {
            assert_eq!(runtime.eval(source).unwrap(), Value::None, "{source:?}");
        }
    }

    #[test]
    fn test_eval_of_a_syntax_error_runs_nothing() {
        let mut runtime = SimpleRuntime::default();
        let result = runtime.eval("let c = 1; let = 2");
        assert!(matches!(result, Err(Error::ParserError(_))), "{result:?}");
        assert_eq!(runtime.get_variable("c"), None);
    }

    #[test]
    fn test_eval_needs_a_separator_between_statements_on_one_line() {
        let mut runtime = SimpleRuntime::default();
        let result = runtime.eval("let x = 1 let y = 2");
        assert!(matches!(result, Err(Error::ParserError(_))), "{result:?}");
        assert_eq!(runtime.get_variable("x"), None);
        assert_eq!(runtime.eval("let x = 1\nlet y = 2").unwrap(), integer(2));
    }

    #[test]
    fn test_eval_statement_evaluates_a_parsed_statement() {
        let mut runtime = SimpleRuntime::default();
        let (rest, statement) = parse_statement("1 + 2").unwrap();
        assert_eq!(rest, "");
        assert_eq!(runtime.eval_statement(&statement).unwrap(), integer(3));
    }

    #[test]
    fn test_set_variable_then_get_variable() {
        let mut runtime = SimpleRuntime::default();
        let runtime: &mut dyn Runtime = &mut runtime;
        assert_eq!(runtime.get_variable("x"), None);
        runtime.set_variable("x", integer(42)).unwrap();
        assert_eq!(runtime.get_variable("x"), Some(integer(42)));
        assert_eq!(runtime.eval("x + 1").unwrap(), integer(43));
        // flt source sees the host's binding, and the host sees flt's
        runtime.eval("let y = x * 2").unwrap();
        assert_eq!(runtime.get_variable("y"), Some(integer(84)));
    }

    #[test]
    fn test_remove_binding() {
        let mut runtime = SimpleRuntime::default();
        let runtime: &mut dyn Runtime = &mut runtime;
        runtime.eval("let x = 1").unwrap();
        assert_eq!(runtime.remove_binding("x"), Some(integer(1)));
        assert_eq!(runtime.remove_binding("x"), None);
        assert_eq!(runtime.get_variable("x"), None);
        assert!(matches!(
            runtime.eval("x"),
            Err(Error::RuntimeError(RuntimeError::UnboundIdentifier(name))) if name == "x"
        ));
        // A function isn't a variable, so it can't be removed as one
        assert_eq!(runtime.remove_binding("typeof"), None);
        assert!(runtime.get_function("typeof").is_some());
    }

    /// Asserts that `result` is `Variable <name> expects <expected>, found <found>`
    fn assert_variable_type_mismatch(
        result: Result<Value, Error>,
        name: &str,
        expected: &str,
        found: &str,
    ) {
        match result {
            Err(Error::RuntimeError(RuntimeError::VariableTypeMismatch {
                name: n,
                expected: e,
                found: f,
            })) => assert_eq!(
                (n.as_str(), e.as_str(), f.as_str()),
                (name, expected, found)
            ),
            other => panic!("expected VariableTypeMismatch for {name}, got {other:?}"),
        }
    }

    #[test]
    fn test_typed_let_binds_a_value_of_its_type() {
        let mut runtime = SimpleRuntime::default();
        assert_eq!(runtime.eval("let n: Number = 1").unwrap(), integer(1));
        assert_eq!(runtime.get_variable("n"), Some(integer(1)));
        assert_eq!(
            runtime.eval("let x: Number | None = None").unwrap(),
            Value::None
        );
    }

    #[test]
    fn test_typed_let_refuses_a_value_of_another_type() {
        let mut runtime = SimpleRuntime::default();
        let result = runtime.eval(r#"let n: Number = "one""#);
        assert_variable_type_mismatch(result, "n", "Number", "String");
        assert_eq!(runtime.get_variable("n"), None);
    }

    #[test]
    fn test_failed_assignment_keeps_the_value_and_type() {
        let mut runtime = SimpleRuntime::default();
        runtime.eval("let n: Number = 1").unwrap();
        let result = runtime.eval(r#"n = "two""#);
        assert_variable_type_mismatch(result, "n", "Number", "String");
        assert_eq!(runtime.get_variable("n"), Some(integer(1)));
        assert_eq!(runtime.eval("n = 2").unwrap(), integer(2));
    }

    #[test]
    fn test_failed_typed_let_keeps_the_earlier_declaration() {
        let mut runtime = SimpleRuntime::default();
        runtime.eval("let n = 1").unwrap();
        let result = runtime.eval("let n: String = 2");
        assert_variable_type_mismatch(result, "n", "String", "Integer");
        assert_eq!(runtime.get_variable("n"), Some(integer(1)));
        // n is still declared without a type
        assert_eq!(
            runtime.eval("n = :two").unwrap(),
            Value::Symbol("two".into())
        );
    }

    #[test]
    fn test_let_without_a_type_clears_the_declared_type() {
        let mut runtime = SimpleRuntime::default();
        runtime.eval("let n: Number = 1").unwrap();
        runtime.eval(r#"let n = "two""#).unwrap();
        assert_eq!(
            runtime.eval("n = :two").unwrap(),
            Value::Symbol("two".into())
        );
    }

    #[test]
    fn test_unknown_type() {
        let mut runtime = SimpleRuntime::default();
        for (source, name) in [
            ("let x: Foo = 1", "Foo"),
            ("let x: typeof = 1", "typeof"),
            ("let x: Number | Foo = 1", "Foo"),
        ] {
            assert!(
                matches!(
                    runtime.eval(source),
                    Err(Error::RuntimeError(RuntimeError::UnknownType(n))) if n == name
                ),
                "{source}"
            );
        }
        assert_eq!(runtime.get_variable("x"), None);
    }

    #[test]
    fn test_typed_let_with_a_native_type() {
        let mut runtime = runtime_with_meters();
        runtime.eval("let d: Meters = meters(5)").unwrap();
        assert_eq!(runtime.get_variable("d"), Some(Value::native(Meters(5))));
        let result = runtime.eval("d = 5");
        assert_variable_type_mismatch(result, "d", "Meters", "Integer");
    }

    #[test]
    fn test_set_variable_is_checked_against_the_declared_type() {
        let mut runtime = SimpleRuntime::default();
        let runtime: &mut dyn Runtime = &mut runtime;
        runtime.eval("let n: Number = 1").unwrap();
        runtime.set_variable("n", integer(2)).unwrap();
        let result = runtime
            .set_variable("n", Value::String("two".into()))
            .map(|()| Value::None);
        assert_variable_type_mismatch(result, "n", "Number", "String");
        assert_eq!(runtime.get_variable("n"), Some(integer(2)));
    }

    #[test]
    fn test_remove_binding_removes_the_declared_type() {
        let mut runtime = SimpleRuntime::default();
        let runtime: &mut dyn Runtime = &mut runtime;
        runtime.eval("let n: Number = 1").unwrap();
        runtime.remove_binding("n");
        assert_eq!(
            runtime.eval(r#"n = "a""#).unwrap(),
            Value::String("a".into())
        );
    }

    #[test]
    fn test_get_function() {
        let mut runtime = runtime_with_meters();
        let runtime: &mut dyn Runtime = &mut runtime;
        runtime.eval("let x = 1").unwrap();
        let function = runtime.get_function("typeof").unwrap();
        assert_eq!(function.r#type().to_string(), "const fn(Any) -> Type");
        let function = runtime.get_function("meters").unwrap();
        assert_eq!(function.r#type().to_string(), "fn(Number) -> Meters");
        for name in ["nope", "x", "Number", "Meters"] {
            assert!(runtime.get_function(name).is_none(), "{name}");
        }
    }

    #[test]
    fn test_register_native_type_info_through_dyn_runtime() {
        let mut runtime = SimpleRuntime::default();
        install_meters(&mut runtime);
        assert_eq!(
            runtime.get_native_type("Meters"),
            Some(NativeTypeInfo::of::<Meters>())
        );
        assert_eq!(
            runtime.eval("typeof(meters(5)) == Meters").unwrap(),
            Value::Boolean(true)
        );
        assert_cannot_bind(
            runtime.eval("let Meters = 1"),
            "Meters",
            ProtectedName::NativeType,
        );
    }

    #[test]
    fn test_boxed_runtime() {
        let mut runtime: Box<dyn Runtime> = Box::new(SimpleRuntime::default());
        install_meters(runtime.as_mut());
        assert_eq!(runtime.eval("meters(3)").unwrap(), Value::native(Meters(3)));
    }

    #[test]
    fn test_typed_let_converts_an_integer_to_a_declared_number() {
        let mut runtime = SimpleRuntime::default();
        let value = runtime.eval("let n: Number = 1").unwrap();
        assert!(matches!(value, Value::Number(_)), "got {value:?}");
        assert!(matches!(runtime.get_variable("n"), Some(Value::Number(_))));
        let value = runtime.eval("n = 2").unwrap();
        assert!(matches!(value, Value::Number(_)), "got {value:?}");
        assert!(matches!(runtime.get_variable("n"), Some(Value::Number(_))));
    }

    #[test]
    fn test_typed_let_keeps_an_integer_that_a_union_member_accepts() {
        let mut runtime = SimpleRuntime::default();
        runtime.eval("let x: Integer | Number = 1").unwrap();
        assert!(matches!(runtime.get_variable("x"), Some(Value::Integer(_))));
        runtime.eval("let y: Number | String = 1").unwrap();
        assert!(matches!(runtime.get_variable("y"), Some(Value::Number(_))));
        runtime.eval("let z = 1").unwrap();
        assert!(matches!(runtime.get_variable("z"), Some(Value::Integer(_))));
    }

    #[test]
    fn test_typed_let_integer_refuses_a_number() {
        let mut runtime = SimpleRuntime::default();
        let result = runtime.eval("let i: Integer = 1.0");
        assert_variable_type_mismatch(result, "i", "Integer", "Number");
        runtime.eval("let i: Integer = 1").unwrap();
        let result = runtime.eval("i = 2.5");
        assert_variable_type_mismatch(result, "i", "Integer", "Number");
        assert!(matches!(runtime.get_variable("i"), Some(Value::Integer(_))));
    }

    #[test]
    fn test_set_variable_converts_an_integer_to_a_declared_number() {
        let mut runtime = SimpleRuntime::default();
        let runtime: &mut dyn Runtime = &mut runtime;
        runtime.eval("let n: Number = 1.5").unwrap();
        runtime.set_variable("n", Value::from(2u64)).unwrap();
        assert!(matches!(runtime.get_variable("n"), Some(Value::Number(_))));
        // A variable without a declared type keeps the integer
        runtime.set_variable("m", Value::from(2u64)).unwrap();
        assert!(matches!(runtime.get_variable("m"), Some(Value::Integer(_))));
    }

    #[test]
    fn test_integer_is_a_built_in_type_name() {
        let mut runtime = SimpleRuntime::default();
        assert_eq!(
            runtime.eval("Integer").unwrap(),
            Value::Type(Type::integer())
        );
        assert!(matches!(
            runtime.eval("let Integer = 1"),
            Err(Error::RuntimeError(RuntimeError::CannotBind { name, .. })) if name == "Integer"
        ));
    }

    // Function declarations (`def`), ADR 019

    /// Evaluates `source` in a fresh runtime and returns the displayed value of its last
    /// statement.
    fn run(source: &str) -> String {
        SimpleRuntime::default()
            .eval(source)
            .unwrap_or_else(|e| panic!("{source:?} should evaluate, got {e}"))
            .to_string()
    }

    /// Evaluates `source` in a fresh runtime and returns the error it raises, as `Debug` text
    /// (which names the `RuntimeError` variant) and as displayed.
    fn run_error(source: &str) -> (String, String) {
        let error = SimpleRuntime::default()
            .eval(source)
            .expect_err(&format!("{source:?} should fail"));
        let message = error.to_string();
        let message = message.strip_prefix("Runtime Error: ").unwrap_or(&message);
        (format!("{error:?}"), message.to_string())
    }

    #[test]
    fn test_return_gives_the_value_of_the_call() {
        assert_eq!(run("def f() -> Integer\n  return 1\n  2\nend\nf()"), "1");
        assert_eq!(run("def f() -> Integer\n  1\nend\nf()"), "1");
        assert_eq!(run("def f()\n  return\nend\nf()"), "None");
    }

    #[test]
    fn test_return_leaves_blocks_and_expressions() {
        let source =
            "def f() -> Integer\n  let x = 1 + if true { return 5 } else { 2 }\n  7\nend\nf()";
        assert_eq!(run(source), "5");
    }

    #[test]
    fn test_return_closes_the_scopes_of_the_call() {
        let mut runtime = SimpleRuntime::default();
        runtime
            .eval("def f() -> Integer\n  let x = 1\n  { let y = 2; return y }\n  3\nend\nf()")
            .unwrap();
        assert!(runtime.frames.is_empty());
        assert_eq!(runtime.call_base, 0);
        assert_eq!(runtime.calls, 0);
    }

    #[test]
    fn test_return_in_a_caller_scope_is_not_confused_with_the_callee() {
        let source = "def inner() -> Integer\n  return 1\nend\ndef outer() -> Integer\n  let n = inner()\n  n + 1\nend\nouter()";
        assert_eq!(run(source), "2");
    }

    #[test]
    fn test_return_value_is_checked_against_the_return_type() {
        let (variant, message) = run_error("def f() -> Integer\n  return \"one\"\nend\nf()");
        assert!(
            variant.starts_with("RuntimeError(ReturnTypeMismatch"),
            "{variant}"
        );
        assert_eq!(message, "Function f returned String, expected Integer");
        let (_, message) = run_error("def f() -> Integer\n  return\nend\nf()");
        assert_eq!(message, "Function f returned None, expected Integer");
        assert_eq!(run("def f() -> Number\n  return 1\nend\nf()"), "1.0");
    }

    #[test]
    fn test_return_after_an_error_leaves_the_runtime_usable() {
        let mut runtime = SimpleRuntime::default();
        assert!(runtime
            .eval("def f() -> Integer\n  return 1 / 0\nend\nf()")
            .is_err());
        assert_eq!(runtime.calls, 0);
        assert_eq!(runtime.eval("1 + 1").unwrap().to_string(), "2");
    }

    #[test]
    fn test_return_with_no_call_raises_return_outside_function() {
        let mut runtime = SimpleRuntime::default();
        let error = runtime
            .eval_statement(&Statement::return_value(Expr::literal_integer(1)))
            .unwrap_err();
        assert!(
            matches!(
                error,
                Error::RuntimeError(RuntimeError::ReturnOutsideFunction)
            ),
            "{error:?}"
        );
        assert_eq!(
            error.to_string(),
            "Runtime Error: Cannot return here: no function is running"
        );
        let error = runtime
            .eval_statement(&Statement::Expr(Expr::Block(vec![Statement::Return(None)])))
            .unwrap_err();
        assert!(matches!(
            error,
            Error::RuntimeError(RuntimeError::ReturnOutsideFunction)
        ));
        assert!(runtime.frames.is_empty());
    }

    #[test]
    fn test_return_at_the_top_level_runs_nothing() {
        let mut runtime = SimpleRuntime::default();
        let result = runtime.eval("let c = 1\nreturn c");
        assert!(matches!(result, Err(Error::ParserError(_))), "{result:?}");
        assert_eq!(runtime.get_variable("c"), None);
    }

    /// The warnings that evaluating `source` gives, displayed.
    fn warnings_of(source: &str) -> Vec<String> {
        let mut runtime = SimpleRuntime::default();
        runtime.eval(source).unwrap();
        runtime
            .take_warnings()
            .iter()
            .map(Warning::to_string)
            .collect()
    }

    const UNREACHABLE_F: &str = "Unreachable code in f: statements after return never run";

    #[test]
    fn test_a_statement_after_a_return_gives_a_warning() {
        let source = "def f() -> Integer\n  return 1\n  2\nend";
        assert_eq!(warnings_of(source), vec![UNREACHABLE_F]);
    }

    #[test]
    fn test_the_warning_is_the_unreachable_code_variant() {
        let mut runtime = SimpleRuntime::default();
        runtime
            .eval("def f() -> Integer\n  return 1\n  2\nend")
            .unwrap();
        assert_eq!(
            runtime.take_warnings(),
            vec![Warning::UnreachableCode {
                function: "f".to_string()
            }]
        );
    }

    #[test]
    fn test_take_warnings_clears_the_warnings() {
        let mut runtime = SimpleRuntime::default();
        runtime
            .eval("def f() -> Integer\n  return 1\n  2\nend")
            .unwrap();
        assert_eq!(runtime.take_warnings().len(), 1);
        assert!(runtime.take_warnings().is_empty());
    }

    #[test]
    fn test_warnings_are_given_oldest_first() {
        let source =
            "def f() -> Integer\n  return 1\n  2\nend\ndef g() -> Integer\n  return 1\n  2\nend";
        assert_eq!(
            warnings_of(source),
            vec![
                UNREACHABLE_F.to_string(),
                UNREACHABLE_F.replace(" f:", " g:")
            ]
        );
    }

    #[test]
    fn test_a_return_as_the_last_statement_gives_no_warning() {
        assert!(warnings_of("def f() -> Integer\n  return 1\nend").is_empty());
        assert!(warnings_of("def f() -> Integer\n  1\n  2\nend").is_empty());
    }

    #[test]
    fn test_one_warning_for_each_list_of_statements() {
        let several = "def f() -> Integer\n  return 1\n  2\n  3\nend";
        assert_eq!(warnings_of(several).len(), 1);
        let arm_and_body =
            "def f(c: Boolean) -> Integer\n  if c\n    return 1\n    2\n  end\n  return 3\n  4\nend";
        assert_eq!(warnings_of(arm_and_body).len(), 2);
    }

    #[test]
    fn test_warnings_in_blocks_and_arms() {
        for body in [
            "{ return 1; 2 }\n  3",
            "if true\n    return 1\n    2\n  end\n  3",
            "if true { return 1; 2 }\n  3",
            "if false\n    1\n  else\n    return 2\n    3\n  end",
        ] {
            let source = format!("def f() -> Integer\n  {body}\nend");
            assert_eq!(warnings_of(&source), vec![UNREACHABLE_F], "{source}");
        }
    }

    #[test]
    fn test_the_check_follows_the_syntax_not_the_flow() {
        let after_if = "def f(c: Boolean) -> Integer\n  if c\n    return 1\n  end\n  2\nend";
        assert!(warnings_of(after_if).is_empty());
        let always = "def f() -> Integer\n  if true { return 1 }\n  2\nend";
        assert!(warnings_of(always).is_empty());
    }

    #[test]
    fn test_the_unreachable_statements_are_not_searched() {
        let source = "def f() -> Integer\n  return 1\n  { return 2; 3 }\nend";
        assert_eq!(warnings_of(source).len(), 1);
    }

    #[test]
    fn test_the_warning_comes_from_the_def_not_from_calls() {
        let mut runtime = SimpleRuntime::default();
        runtime
            .eval("def f() -> Integer\n  return 1\n  2\nend")
            .unwrap();
        runtime.take_warnings();
        runtime.eval("f()\nf()").unwrap();
        assert!(runtime.take_warnings().is_empty());
    }

    #[test]
    fn test_each_overload_gives_its_own_warning() {
        let source = "def f(n: Integer) -> Integer\n  return n\n  0\nend\ndef f(s: String) -> String\n  return s\n  \"\"\nend";
        assert_eq!(warnings_of(source).len(), 2);
    }

    #[test]
    fn test_a_warning_does_not_change_the_function() {
        let mut runtime = SimpleRuntime::default();
        let value = runtime
            .eval("def f() -> Integer\n  return 1\n  2\nend\nf()")
            .unwrap();
        assert_eq!(value.to_string(), "1");
    }

    #[test]
    fn test_a_def_that_fails_gives_no_warning() {
        let mut runtime = SimpleRuntime::default();
        runtime
            .eval("def f(s: String) -> Integer\n  1\nend")
            .unwrap();
        let result = runtime.eval("def f(s: String) -> Integer\n  return 1\n  2\nend");
        assert!(result.is_err());
        assert!(runtime.take_warnings().is_empty());
    }

    #[test]
    fn test_eval_statement_gives_warnings_too() {
        let mut runtime = SimpleRuntime::default();
        for statement in parse_statements("def f() -> Integer\n  return 1\n  2\nend").unwrap() {
            runtime.eval_statement(&statement).unwrap();
        }
        assert_eq!(runtime.take_warnings().len(), 1);
    }

    const MOD: &str = "def mod(n: Integer, d: Integer) -> Integer\n  n - (n // d) * d\nend\n";

    #[test]
    fn test_def_gives_none() {
        assert_eq!(run("def one() -> Integer\n  1\nend"), "None");
    }

    #[test]
    fn test_def_function_can_be_called() {
        assert_eq!(run(&format!("{MOD}mod(7, 3)")), "1");
        assert_eq!(run(&format!("{MOD}mod 7, 3")), "1");
        assert_eq!(run(&format!("{MOD}mod(2, 3)")), "2");
        assert_eq!(run(&format!("{MOD}7 |> mod(3)")), "1");
    }

    #[test]
    fn test_def_function_type() {
        assert_eq!(
            run(&format!("{MOD}typeof(mod)")),
            "fn(Integer, Integer) -> Integer"
        );
        assert_eq!(
            run("def log(label: String, *values: Any, level: Symbol = :info)\n  None\nend\ntypeof(log)"),
            "fn(String, *Any, level: Symbol) -> None"
        );
        assert_eq!(
            run("def options(**opts: Any) -> Map\n  opts\nend\ntypeof(options)"),
            "fn(**Any) -> Map"
        );
        assert_eq!(run("def nothing()\nend\ntypeof(nothing)"), "fn() -> None");
    }

    #[test]
    fn test_def_function_is_a_function_value() {
        assert_eq!(run("def one() -> Integer\n  1\nend\nlet f = one\nf()"), "1");
        assert_eq!(run("def one() -> Integer\n  1\nend\none"), "<fn one>");
    }

    #[test]
    fn test_def_argument_checks_are_the_same_as_for_a_native_function() {
        let (_, message) = run_error(&format!("{MOD}mod(1)"));
        assert_eq!(message, "Function mod expected 2 argument(s), found 1");
        let (_, message) = run_error(&format!("{MOD}mod(1, \"two\")"));
        assert_eq!(message, "Argument d of mod expects Integer, found String");
        let (_, message) = run_error(&format!("{MOD}mod(1, 2, k: 3)"));
        assert_eq!(
            message,
            "Function mod got an unexpected keyword argument: k"
        );
    }

    #[test]
    fn test_def_number_parameter_and_result_convert_an_integer() {
        assert_eq!(
            run("def same(n: Number) -> Number\n  n\nend\nsame(1)"),
            "1.0"
        );
        assert_eq!(run("def one() -> Number\n  1\nend\none()"), "1.0");
    }

    #[test]
    fn test_def_variadic_parameter_is_an_array() {
        let collect = "def collect(*values: Any) -> Array\n  values\nend\n";
        assert_eq!(
            run(&format!("{collect}collect(1, :a, \"b\")")),
            "[1, :a, \"b\"]"
        );
        assert_eq!(run(&format!("{collect}collect()")), "[]");
    }

    #[test]
    fn test_def_rest_keywords_parameter_is_a_map() {
        let options = "def options(**opts: Any) -> Map\n  opts\nend\n";
        assert_eq!(
            run(&format!("{options}options(color: :red, size: 3)")),
            "{color: :red, size: 3}"
        );
        assert_eq!(run(&format!("{options}options()")), "{}");
    }

    #[test]
    fn test_def_keyword_defaults() {
        let greet = "def greet(name: String, greeting: String = \"Hello\") -> String\n  greeting <> \", \" <> name\nend\n";
        assert_eq!(run(&format!("{greet}greet(\"Ann\")")), "\"Hello, Ann\"");
        assert_eq!(
            run(&format!("{greet}greet(\"Ann\", greeting: \"Hi\")")),
            "\"Hi, Ann\""
        );
        let (_, message) = run_error(&format!("{greet}greet(\"Ann\", greeting: 1)"));
        assert_eq!(
            message,
            "Keyword argument greeting of greet expects String, found Integer"
        );
    }

    #[test]
    fn test_def_default_can_use_a_global_constant() {
        let source = "const BASE = 1\n\
            def plus(n: Integer, by: Integer = BASE) -> Integer\n  n + by\nend\n\
            plus(10)";
        assert_eq!(run(source), "11");
    }

    #[test]
    fn test_def_default_cannot_use_another_parameter() {
        let (_, message) =
            run_error("def f(a: Integer, b: Integer = a) -> Integer\n  b\nend\nf(1)");
        assert_eq!(message, "Unbound identifier: a");
    }

    #[test]
    fn test_def_default_is_checked_against_the_keyword_type() {
        let (_, message) = run_error("def f(k: Integer = \"one\") -> Integer\n  k\nend\nf()");
        assert_eq!(
            message,
            "Keyword argument k of f expects Integer, found String"
        );
    }

    #[test]
    fn test_def_value_is_the_last_statement() {
        assert_eq!(run("def two() -> Integer\n  1\n  2\nend\ntwo()"), "2");
        assert_eq!(run("def nothing()\nend\nnothing()"), "None");
    }

    #[test]
    fn test_def_without_a_return_type_returns_none() {
        let (variant, message) = run_error("def one()\n  1\nend\none()");
        assert!(
            variant.starts_with("RuntimeError(ReturnTypeMismatch"),
            "{variant}"
        );
        assert_eq!(message, "Function one returned Integer, expected None");
        assert_eq!(run("def none()\n  None\nend\nnone()"), "None");
    }

    #[test]
    fn test_def_result_is_checked_against_the_return_type() {
        let (variant, message) = run_error("def f() -> String\n  1\nend\nf()");
        assert!(
            variant.starts_with("RuntimeError(ReturnTypeMismatch"),
            "{variant}"
        );
        assert_eq!(message, "Function f returned Integer, expected String");
    }

    #[test]
    fn test_def_parameters_and_lets_are_local_to_the_call() {
        let (_, message) = run_error("def id(n: Integer) -> Integer\n  n\nend\nid(1)\nn");
        assert_eq!(message, "Unbound identifier: n");
        let (_, message) =
            run_error("def f() -> Integer\n  let inner = 1\n  inner\nend\nf()\ninner");
        assert_eq!(message, "Unbound identifier: inner");
    }

    #[test]
    fn test_def_body_reads_constants_and_a_parameter_hides_a_variable() {
        assert_eq!(
            run("const BASE = 10\ndef plus(n: Integer) -> Integer\n  n + BASE\nend\nplus(1)"),
            "11"
        );
        assert_eq!(
            run("let n = 100\ndef id(n: Integer) -> Integer\n  n\nend\nid(1)"),
            "1"
        );
    }

    #[test]
    fn test_def_parameter_keeps_its_declared_type() {
        let (_, message) = run_error("def f(n: Integer) -> Integer\n  n = \"two\"\n  1\nend\nf(1)");
        assert_eq!(message, "Variable n expects Integer, found String");
    }

    #[test]
    fn test_def_assignment_changes_the_nearest_binding() {
        assert_eq!(
            run("def f(n: Integer) -> Integer\n  n = n + 1\n  n\nend\nf(1)"),
            "2"
        );
        let (_, message) = run_error("def f() -> Integer\n  x = 1\n  x\nend\nf()\nx");
        assert_eq!(message, "Unbound identifier: x");
    }

    #[test]
    fn test_def_function_can_call_itself() {
        let factorial = "def factorial(n: Integer) -> Integer\n  if n <= 1 { 1 } else { n * factorial(n - 1) }\nend\n";
        assert_eq!(run(&format!("{factorial}factorial(5)")), "120");
        let depth = "def depth(n: Integer) -> Integer\n  let here = n + 0\n  if n == 0 { 0 } else { depth(n - 1) + here }\nend\ndepth(3)";
        assert_eq!(run(depth), "6");
    }

    #[test]
    fn test_def_with_the_same_name_adds_an_overload() {
        let show = "def show(x: Integer) -> String\n  \"integer\"\nend\n\
            def show(x: String) -> String\n  \"string\"\nend\n";
        assert_eq!(
            run(&format!("{show}[show(1), show(\"a\")]")),
            "[\"integer\", \"string\"]"
        );
        assert_eq!(
            run(&format!("{show}typeof(show)")),
            "fn(Integer) -> String | fn(String) -> String"
        );
        let arities = "def f() -> String\n  \"none\"\nend\ndef f(x: Any) -> String\n  \"one\"\nend\n[f(), f(1)]";
        assert_eq!(run(arities), "[\"none\", \"one\"]");
    }

    #[test]
    fn test_def_with_an_equal_parameter_signature_is_a_duplicate_overload() {
        for second in [
            // Only the return type differs
            "def foo(s: String) -> String\n  \"a\"\nend",
            // Only a positional name differs
            "def foo(text: String) -> Number\n  2\nend",
        ] {
            let source = format!("def foo(s: String) -> Number\n  1\nend\n{second}");
            let (variant, _) = run_error(&source);
            assert!(
                variant.contains("DuplicateOverload"),
                "{source:?}: {variant}"
            );
        }
        let source = "def foo(s: String, n: Number = 0) -> Number\n  n\nend\n\
            def foo(s: String, n: Number = 1) -> Number\n  n\nend";
        let (variant, _) = run_error(source);
        assert!(
            variant.starts_with("RuntimeError(DuplicateOverload"),
            "{variant}"
        );
    }

    #[test]
    fn test_def_overloads_with_different_keywords_are_not_duplicates() {
        let source = "def foo(s: String, n: Number = 0) -> Number\n  n\nend\n\
            def foo(s: String, t: String = \"\") -> Number\n  1\nend\nfoo(\"a\", n: 5)";
        assert_eq!(run(source), "5.0");
    }

    #[test]
    fn test_def_cannot_use_a_name_that_is_in_use() {
        for source in [
            "def Number() -> Integer\n  1\nend",
            "let x = 1\ndef x() -> Integer\n  1\nend",
        ] {
            let (variant, _) = run_error(source);
            assert!(
                variant.contains("NameAlreadyBound"),
                "{source:?}: {variant}"
            );
        }
    }

    #[test]
    fn test_def_cannot_add_an_overload_to_a_native_function() {
        let mut runtime = SimpleRuntime::default();
        runtime
            .register_function(NativeFunction::new(
                FunctionDefinition::new(
                    "identity",
                    Type::any(),
                    vec![Argument::new("v", Type::any())],
                ),
                |args| Ok(args.get::<&Value>("v")?.clone()),
            ))
            .unwrap();
        let error = runtime
            .eval("def identity(v: String) -> String\n  v\nend")
            .expect_err("a def should not add an overload to a native function");
        assert!(
            format!("{error:?}").contains("NameAlreadyBound"),
            "{error:?}"
        );
    }

    #[test]
    fn test_def_on_one_line() {
        assert_eq!(
            run("def double(n: Number) -> Number n * 2 end\ndouble(21)"),
            "42.0"
        );
        assert_eq!(run("def one() 1 end; typeof(one)"), "fn() -> None");
    }

    #[test]
    fn test_def_function_cannot_be_called_by_the_host_directly() {
        let mut runtime = SimpleRuntime::default();
        runtime.eval("def one() -> Integer 1 end").unwrap();
        let function = runtime.get_function("one").unwrap();
        assert!(matches!(
            function.call(&[]),
            Err(Error::RuntimeError(RuntimeError::DeclaredInFlt(name))) if name == "one"
        ));
    }

    #[test]
    fn test_def_function_name_cannot_be_bound() {
        let (_, message) = run_error("def one() -> Integer\n  1\nend\nlet one = 2");
        assert_eq!(message, "Cannot bind one: it's a function");
    }

    // Brace blocks and block scopes, ADR 020 and ADR 021

    #[test]
    fn test_block_evaluates_to_its_last_statement() {
        assert_eq!(run("{ 1 }"), "1");
        assert_eq!(run("{ let a = 1; a * 2 }"), "2");
        assert_eq!(run("{\n  let a = 1\n  a + 1\n}"), "2");
        assert_eq!(run("{ let a = 3 }"), "3");
        assert_eq!(run("{ 1 } + { 2 }"), "3");
    }

    #[test]
    fn test_empty_block_evaluates_to_none() {
        assert_eq!(run("if true {}"), "None");
        assert_eq!(run("if false 1 else {}"), "None");
    }

    #[test]
    fn test_parenthesized_braces_as_an_arm_is_an_empty_map() {
        assert_eq!(run("if true ({})"), "{}");
    }

    #[test]
    fn test_block_let_is_gone_after_the_block() {
        let (_, message) = run_error("{ let a = 1 }\na");
        assert_eq!(message, "Unbound identifier: a");
    }

    #[test]
    fn test_block_reads_a_global_variable() {
        assert_eq!(run("let g = 10\n{ g + 1 }"), "11");
    }

    #[test]
    fn test_block_let_hides_an_outer_variable_until_the_block_ends() {
        assert_eq!(
            run("let x = 1\nlet inside = { let x = 10; x + 1 }\n[inside, x]"),
            "[11, 1]"
        );
    }

    #[test]
    fn test_block_let_with_a_type_does_not_change_the_outer_type() {
        assert_eq!(run("let n: Integer = 1\n{ let n = \"one\" }\nn"), "1");
        let (_, message) = run_error("{ let n: Integer = 1.5 }");
        assert_eq!(message, "Variable n expects Integer, found Number");
    }

    #[test]
    fn test_block_assignment_changes_the_nearest_binding() {
        assert_eq!(run("let x = 1\n{ x = 2 }\nx"), "2");
        assert_eq!(run("let x = 1\n{ let x = 2; x = 3 }\nx"), "1");
        assert_eq!(run("{ let a = 1; { a = 2 }; a }"), "2");
    }

    #[test]
    fn test_block_assignment_keeps_to_the_declared_type() {
        let (_, message) = run_error("let n: Integer = 1\n{ n = \"one\" }");
        assert_eq!(message, "Variable n expects Integer, found String");
    }

    #[test]
    fn test_block_assignment_to_an_unbound_name_declares_it_in_the_block() {
        let (_, message) = run_error("{ z = 5 }\nz");
        assert_eq!(message, "Unbound identifier: z");
        assert_eq!(run("{ z = 5; z }"), "5");
    }

    #[test]
    fn test_nested_blocks_see_outer_names_but_not_the_reverse() {
        assert_eq!(run("{ let a = 1; { let b = a + 1; b + 1 } }"), "3");
        let (_, message) = run_error("{ { let b = 1 }; b }");
        assert_eq!(message, "Unbound identifier: b");
    }

    #[test]
    fn test_if_arms_have_scopes_of_their_own() {
        assert_eq!(run("if true { let a = 1; a * 2 } else { 0 }"), "2");
        assert_eq!(run("if false { 0 } else { let b = 3; b }"), "3");
        let (_, message) = run_error("if true { let a = 1 }\na");
        assert_eq!(message, "Unbound identifier: a");
        let (_, message) = run_error("if false 0 else { let b = 1 }\nb");
        assert_eq!(message, "Unbound identifier: b");
    }

    #[test]
    fn test_if_condition_is_evaluated_in_the_enclosing_scope() {
        assert_eq!(
            run("let c = true\nlet r = if c { let c = false; c } else { true }\n[r, c]"),
            "[false, true]"
        );
    }

    #[test]
    fn test_block_in_a_function_body_sees_the_parameters() {
        let source = "def inc(n: Integer) -> Integer\n  { let m = n + 1; m }\nend\ninc(1)";
        assert_eq!(run(source), "2");
        let source = "def f(n: Integer) -> Integer\n  { n = n + 1 }\n  n\nend\nf(1)";
        assert_eq!(run(source), "2");
    }

    #[test]
    fn test_block_let_in_a_function_body_is_gone_after_the_block() {
        let (_, message) = run_error("def f() -> Integer\n  { let a = 1 }\n  a\nend\nf()");
        assert_eq!(message, "Unbound identifier: a");
    }

    #[test]
    fn test_function_does_not_see_the_blocks_of_its_caller() {
        let source = "def show() -> Integer\n  a\nend\n{ let a = 1; show() }";
        let (_, message) = run_error(source);
        assert_eq!(message, "Unbound identifier: a");
    }

    #[test]
    fn test_function_called_in_a_block_reads_global_constants() {
        let source = "const G = 5\ndef get() -> Integer\n  G\nend\n{ let a = 1; get() + a }";
        assert_eq!(run(source), "6");
    }

    #[test]
    fn test_block_in_a_function_body_does_not_see_the_blocks_of_the_caller() {
        let source = "def show() -> Integer\n  { a }\nend\n{ let a = 1; show() }";
        let (_, message) = run_error(source);
        assert_eq!(message, "Unbound identifier: a");
    }

    #[test]
    fn test_block_cannot_bind_a_protected_name() {
        let (_, message) = run_error("{ let Number = 1 }");
        assert!(message.contains("Number"), "{message}");
    }

    #[test]
    fn test_def_in_a_block_is_not_allowed() {
        let (debug, message) = run_error("{\n  def one() -> Integer\n    1\n  end\n}");
        assert!(debug.contains("DefNotAtTopLevel"), "{debug}");
        assert_eq!(
            message,
            "Cannot define one here: a function can only be declared at the top level"
        );
        let (debug, _) = run_error("if true {\n  def one() -> Integer\n    1\n  end\n}");
        assert!(debug.contains("DefNotAtTopLevel"), "{debug}");
    }

    #[test]
    fn test_def_in_a_function_body_is_not_allowed() {
        let source = "def outer() -> Integer\n  def inner() -> Integer\n    1\n  end\n  inner()\nend\nouter()";
        let (debug, message) = run_error(source);
        assert!(debug.contains("DefNotAtTopLevel"), "{debug}");
        assert!(message.starts_with("Cannot define inner here"), "{message}");
    }

    #[test]
    fn test_def_at_the_top_level_is_allowed_after_a_block_and_after_an_error() {
        let mut runtime = SimpleRuntime::default();
        assert!(runtime.eval("{ def one() -> Integer\n 1\nend }").is_err());
        // The failed block left no scope behind, so a `def` is allowed again
        runtime.eval("def one() -> Integer\n  1\nend").unwrap();
        assert_eq!(runtime.eval("{ one() }").unwrap().to_string(), "1");
    }

    #[test]
    fn test_error_in_a_block_closes_its_scope() {
        let mut runtime = SimpleRuntime::default();
        runtime.eval("let x = 1").unwrap();
        assert!(runtime.eval("{ let x = 2; { let y = 3; 1 / 0 } }").is_err());
        assert_eq!(runtime.eval("x").unwrap().to_string(), "1");
        assert!(runtime.eval("y").is_err());
        // A new declaration is global again, not left in a block that was never closed
        runtime.eval("let z = 4").unwrap();
        assert_eq!(runtime.get_variable("z"), Some(Value::Integer(4.into())));
    }

    #[test]
    fn test_error_in_a_function_called_in_a_block_closes_both_scopes() {
        let mut runtime = SimpleRuntime::default();
        let source = "def boom() -> Integer\n  { 1 / 0 }\nend\n{ let a = 1; boom() }";
        assert!(runtime.eval(source).is_err());
        runtime.eval("let z = 4").unwrap();
        assert!(runtime.get_variable("z").is_some());
        assert!(runtime.eval("a").is_err());
    }

    #[test]
    fn test_host_sees_only_the_global_scope() {
        let mut runtime = SimpleRuntime::default();
        runtime.eval("{ let hidden = 1 }").unwrap();
        assert_eq!(runtime.get_variable("hidden"), None);
    }

    #[test]
    fn test_body_cannot_read_a_global_variable() {
        let (debug, message) =
            run_error("let base = 10\ndef plus(n: Integer) -> Integer\n  n + base\nend\nplus(1)");
        assert!(debug.contains("UnboundIdentifier"), "{debug}");
        assert_eq!(message, "Unbound identifier: base");
    }

    #[test]
    fn test_block_in_a_body_cannot_read_a_global_variable() {
        let source = "let base = 10\ndef f() -> Integer\n  { base }\nend\nf()";
        let (_, message) = run_error(source);
        assert_eq!(message, "Unbound identifier: base");
    }

    #[test]
    fn test_body_cannot_call_a_function_that_a_variable_holds() {
        let source = "let g = typeof\ndef f() -> Type\n  g(1)\nend\nf()";
        let (debug, message) = run_error(source);
        assert!(debug.contains("UndefinedFunction"), "{debug}");
        assert_eq!(message, "Undefined function: g");
    }

    #[test]
    fn test_body_sees_constants_functions_and_type_names() {
        let source = "const STEP = 2\n\
            def double(n: Integer) -> Integer\n  n * 2\nend\n\
            def f(n: Integer) -> Type\n  let m = double(n) + STEP\n  typeof(m)\nend\n\
            f(1)";
        assert_eq!(run(source), "Integer");
        assert_eq!(run("def kind() -> Type\n  Integer\nend\nkind()"), "Integer");
    }

    #[test]
    fn test_body_sees_a_constant_declared_after_the_function() {
        let source = "def f() -> Integer\n  STEP\nend\nconst STEP = 2\nf()";
        assert_eq!(run(source), "2");
    }

    #[test]
    fn test_assignment_in_a_body_declares_a_local_and_keeps_the_global_variable() {
        let mut runtime = SimpleRuntime::default();
        let source = "let counter = 0\n\
            def write() -> Integer\n  counter = 1\n  counter\nend\n\
            [write(), write(), counter]";
        assert_eq!(runtime.eval(source).unwrap().to_string(), "[1, 1, 0]");
        assert_eq!(runtime.get_variable("counter").unwrap().to_string(), "0");
        assert!(runtime.take_warnings().is_empty());
    }

    #[test]
    fn test_assignment_in_a_body_does_not_count_in_a_global_variable() {
        let source = "let counter = 0\ndef bump()\n  counter = counter + 1\nend\nbump()";
        let (_, message) = run_error(source);
        assert_eq!(message, "Unbound identifier: counter");
    }

    #[test]
    fn test_let_in_a_body_hides_a_global_variable_with_no_warning() {
        let mut runtime = SimpleRuntime::default();
        let source = "let x = 1\ndef f() -> Integer\n  let x = 2\n  x\nend\n[f(), x]";
        assert_eq!(runtime.eval(source).unwrap().to_string(), "[2, 1]");
        assert!(runtime.take_warnings().is_empty());
    }

    #[test]
    fn test_assignment_in_a_body_to_a_global_constant_is_a_rebind() {
        let mut runtime = SimpleRuntime::default();
        let result = runtime.eval("const LIMIT = 10\ndef f()\n  LIMIT = 1\nend\nf()");
        assert_constant_rebound(result, "LIMIT");
    }

    #[test]
    fn test_default_can_use_a_type_name() {
        let source = "def kind(t: Type = Integer) -> Type\n  t\nend\nkind()";
        assert_eq!(run(source), "Integer");
    }

    #[test]
    fn test_default_cannot_use_a_global_variable() {
        let source = "let base = 1\n\
            def plus(n: Integer, by: Integer = base) -> Integer\n  n + by\nend\n\
            plus(10)";
        let (debug, message) = run_error(source);
        assert!(debug.contains("UnboundIdentifier"), "{debug}");
        assert_eq!(message, "Unbound identifier: base");
    }

    #[test]
    fn test_default_can_call_a_native_function_that_is_const() {
        let source = "def kind(t: Type = typeof(1)) -> Type\n  t\nend\nkind()";
        assert_eq!(run(source), "Integer");
    }

    #[test]
    fn test_default_cannot_call_a_native_function_that_is_not_const() {
        let mut runtime = runtime_with_tick();
        let error = runtime
            .eval("def f(t: Integer = tick()) -> Integer\n  t\nend\nf()")
            .unwrap_err();
        assert_non_const_call(&error, "tick");
    }

    #[test]
    fn test_default_cannot_call_a_function_declared_with_def() {
        let source = "def one() -> Integer\n  1\nend\n\
            def plus(n: Integer, by: Integer = one()) -> Integer\n  n + by\nend\n\
            plus(10)";
        let (debug, message) = run_error(source);
        assert!(debug.contains("NonConstFunctionCall"), "{debug}");
        assert_eq!(
            message,
            "Function one is not const and cannot be called here"
        );
    }

    #[test]
    fn test_default_can_call_a_const_function() {
        let source = "const def seconds(m: Integer) -> Integer\n  m * 60\nend\n\
            def wait(t: Integer = seconds(2)) -> Integer\n  t\nend\n\
            wait()";
        assert_eq!(run(source), "120");
    }

    #[test]
    fn test_default_is_not_evaluated_when_the_call_gives_the_keyword() {
        let source = "let base = 1\n\
            def plus(n: Integer, by: Integer = base) -> Integer\n  n + by\nend\n\
            plus(10, by: 5)";
        assert_eq!(run(source), "15");
    }

    #[test]
    fn test_visibility_is_restored_after_a_call_with_a_default() {
        let source = "let base = 1\n\
            def f(by: Integer = 2) -> Integer\n  by\nend\n\
            f()\n\
            base";
        assert_eq!(run(source), "1");
    }

    #[test]
    fn test_visibility_is_restored_after_an_error_in_a_call() {
        let mut runtime = SimpleRuntime::default();
        runtime
            .eval("let base = 1\ndef f() -> Integer\n  base\nend")
            .unwrap();
        assert!(runtime.eval("f()").is_err());
        assert_eq!(runtime.eval("base").unwrap().to_string(), "1");
    }

    #[test]
    fn test_host_variable_is_not_visible_in_a_function_but_a_constant_is() {
        let mut runtime = SimpleRuntime::default();
        runtime.set_variable("v", Value::from(1u64)).unwrap();
        runtime.declare_constant("C", Value::from(2u64)).unwrap();
        runtime
            .eval("def read_v() -> Integer\n  v\nend\ndef read_c() -> Integer\n  C\nend")
            .unwrap();
        assert_eq!(runtime.get_variable("v").unwrap().to_string(), "1");
        assert!(runtime.eval("read_v()").is_err());
        assert_eq!(runtime.eval("read_c()").unwrap().to_string(), "2");
    }

    /// The error that evaluating `source` gives, displayed.
    fn error_of(source: &str) -> String {
        let mut runtime = SimpleRuntime::default();
        runtime.eval(source).unwrap_err().to_string()
    }

    fn assert_constant_rebound(result: Result<Value, Error>, name: &str) {
        match result {
            Err(Error::RuntimeError(RuntimeError::ConstantRebound { name: found })) => {
                assert_eq!(found, name)
            }
            other => panic!("expected ConstantRebound for {name}, got {other:?}"),
        }
    }

    #[test]
    fn test_const_binds_the_value() {
        let mut runtime = SimpleRuntime::default();
        assert_eq!(runtime.eval("const A = 1").unwrap(), integer(1));
        assert_eq!(runtime.eval("A + 1").unwrap(), integer(2));
        assert_eq!(runtime.get_variable("A"), Some(integer(1)));
    }

    #[test]
    fn test_typed_const_converts_and_checks_the_value() {
        let mut runtime = SimpleRuntime::default();
        assert_eq!(
            runtime.eval("const N: Number = 1").unwrap().to_string(),
            "1.0"
        );
        assert_variable_type_mismatch(
            runtime.eval("const I: Integer = 1.0"),
            "I",
            "Integer",
            "Number",
        );
        assert!(matches!(
            runtime.eval("const T: Foo = 1"),
            Err(Error::RuntimeError(RuntimeError::UnknownType(name))) if name == "Foo"
        ));
        // A failed declaration binds nothing and marks nothing
        assert_eq!(runtime.get_variable("I"), None);
        assert_eq!(runtime.eval("const I: Integer = 1").unwrap(), integer(1));
    }

    #[test]
    fn test_const_cannot_use_a_protected_name() {
        let mut runtime = SimpleRuntime::default();
        assert!(matches!(
            runtime.eval("const Number = 1"),
            Err(Error::RuntimeError(RuntimeError::CannotBind { .. }))
        ));
        assert!(matches!(
            runtime.eval("const typeof = 1"),
            Err(Error::RuntimeError(RuntimeError::CannotBind { .. }))
        ));
    }

    #[test]
    fn test_a_constant_cannot_be_rebound_in_its_scope() {
        for rebind in ["let A = 2", "let A: Integer = 2", "A = 2", "const A = 2"] {
            let mut runtime = SimpleRuntime::default();
            runtime.eval("const A = 1").unwrap();
            assert_constant_rebound(runtime.eval(rebind), "A");
            assert_eq!(runtime.get_variable("A"), Some(integer(1)), "{rebind}");
        }
    }

    #[test]
    fn test_the_rebind_error_message() {
        assert_eq!(
            error_of("const A = 1\nA = 2"),
            "Runtime Error: Cannot rebind constant A"
        );
    }

    #[test]
    fn test_a_rebind_does_not_evaluate_the_value() {
        let mut runtime = SimpleRuntime::default();
        runtime.eval("const A = 1").unwrap();
        // `nothing()` is not defined: evaluating it would be UndefinedFunction
        assert_constant_rebound(runtime.eval("A = nothing()"), "A");
        assert_constant_rebound(runtime.eval("const A = nothing()"), "A");
    }

    #[test]
    fn test_a_variable_becomes_a_constant() {
        let mut runtime = SimpleRuntime::default();
        runtime.eval("let a = 1").unwrap();
        runtime.eval("const a = 2").unwrap();
        assert_constant_rebound(runtime.eval("a = 3"), "a");
        assert!(runtime.take_warnings().is_empty());
    }

    #[test]
    fn test_a_copy_of_a_constant_is_a_variable() {
        let mut runtime = SimpleRuntime::default();
        runtime.eval("const A = 1").unwrap();
        runtime.eval("let b = A").unwrap();
        assert_eq!(runtime.eval("b = 2").unwrap(), integer(2));
        assert_eq!(runtime.get_variable("A"), Some(integer(1)));
    }

    #[test]
    fn test_set_variable_on_a_constant_fails() {
        let mut runtime = SimpleRuntime::default();
        runtime.eval("const A = 1").unwrap();
        let result = runtime.set_variable("A", integer(2)).map(|()| Value::None);
        assert_constant_rebound(result, "A");
        assert_eq!(runtime.get_variable("A"), Some(integer(1)));
    }

    #[test]
    fn test_declare_constant() {
        let mut runtime = SimpleRuntime::default();
        let runtime: &mut dyn Runtime = &mut runtime;
        runtime.declare_constant("A", integer(1)).unwrap();
        assert_eq!(runtime.get_variable("A"), Some(integer(1)));
        assert_eq!(runtime.eval("A + 1").unwrap(), integer(2));
        assert_constant_rebound(runtime.eval("A = 2"), "A");
        let result = runtime
            .declare_constant("A", integer(3))
            .map(|()| Value::None);
        assert_constant_rebound(result, "A");
        assert_eq!(runtime.get_variable("A"), Some(integer(1)));
    }

    #[test]
    fn test_declare_constant_replaces_a_variable() {
        let mut runtime = SimpleRuntime::default();
        let runtime: &mut dyn Runtime = &mut runtime;
        runtime.eval("let a = 1").unwrap();
        runtime.declare_constant("a", integer(2)).unwrap();
        assert_eq!(runtime.get_variable("a"), Some(integer(2)));
        assert_constant_rebound(runtime.eval("a = 3"), "a");
    }

    #[test]
    fn test_declare_constant_refuses_a_protected_name() {
        let mut runtime = SimpleRuntime::default();
        for name in ["Number", "typeof"] {
            assert!(matches!(
                runtime.declare_constant(name, integer(1)),
                Err(Error::RuntimeError(RuntimeError::CannotBind { .. }))
            ));
        }
    }

    #[test]
    fn test_remove_binding_removes_a_constant() {
        let mut runtime = SimpleRuntime::default();
        let runtime: &mut dyn Runtime = &mut runtime;
        runtime.eval("const A = 1").unwrap();
        assert_eq!(runtime.remove_binding("A"), Some(integer(1)));
        assert_eq!(runtime.get_variable("A"), None);
        // The mark went with the binding
        assert_eq!(runtime.eval("let A = 2").unwrap(), integer(2));
        assert_eq!(runtime.eval("A = 3").unwrap(), integer(3));
    }

    #[test]
    fn test_hiding_a_constant_in_a_block_warns() {
        let source = "const A = 1\n{ let A = 2 }";
        assert_eq!(
            warnings_of(source),
            vec!["Constant A is hidden by a new binding"]
        );
        let mut runtime = SimpleRuntime::default();
        runtime.eval(source).unwrap();
        assert_eq!(
            runtime.take_warnings(),
            vec![Warning::ConstantHidden {
                name: "A".to_string()
            }]
        );
        assert_eq!(runtime.get_variable("A"), Some(integer(1)));
    }

    #[test]
    fn test_hiding_a_constant_with_a_const_warns() {
        assert_eq!(
            warnings_of("const A = 1\n{ const A = 2 }"),
            vec!["Constant A is hidden by a new binding"]
        );
    }

    #[test]
    fn test_hiding_a_constant_in_a_function_body_warns() {
        let source = "const A = 1\ndef f() -> Integer\n  let A = 2\n  A\nend\nf()";
        assert_eq!(
            warnings_of(source),
            vec!["Constant A is hidden by a new binding"]
        );
    }

    #[test]
    fn test_hiding_a_constant_of_an_outer_block_warns() {
        assert_eq!(
            warnings_of("{ const A = 1\n  { let A = 2 } }"),
            vec!["Constant A is hidden by a new binding"]
        );
    }

    #[test]
    fn test_a_parameter_hides_a_constant_without_a_warning() {
        let source = "const A = 1\ndef f(A: Integer) -> Integer\n  A\nend\nf(2)";
        assert!(warnings_of(source).is_empty());
    }

    #[test]
    fn test_a_failed_hiding_declaration_gives_no_warning() {
        let mut runtime = SimpleRuntime::default();
        runtime.eval("const A = 1").unwrap();
        assert!(runtime.eval(r#"{ let A: Integer = "x" }"#).is_err());
        assert!(runtime.take_warnings().is_empty());
    }

    #[test]
    fn test_an_ordinary_shadowing_gives_no_warning() {
        assert!(warnings_of("let a = 1\n{ let a = 2 }").is_empty());
    }

    #[test]
    fn test_assigning_a_constant_from_an_inner_scope_is_a_rebind() {
        let mut runtime = SimpleRuntime::default();
        runtime.eval("const A = 1").unwrap();
        assert_constant_rebound(runtime.eval("{ A = 2 }"), "A");
        runtime.eval("def f() A = 3 end").unwrap();
        assert_constant_rebound(runtime.eval("f()"), "A");
        assert_eq!(runtime.get_variable("A"), Some(integer(1)));
    }

    #[test]
    fn test_assigning_after_hiding_changes_the_inner_variable() {
        let mut runtime = SimpleRuntime::default();
        runtime.eval("const A = 1").unwrap();
        assert_eq!(
            runtime.eval("{ let A = 2\n  A = 3\n  A }").unwrap(),
            integer(3)
        );
        assert_eq!(runtime.get_variable("A"), Some(integer(1)));
    }

    #[test]
    fn test_a_constant_ends_with_its_scope() {
        let mut runtime = SimpleRuntime::default();
        runtime.eval("{ const A = 1 }").unwrap();
        assert_eq!(runtime.eval("const A = 2").unwrap(), integer(2));
        runtime
            .eval("def f() -> Integer\n  const B = 1\n  B\nend")
            .unwrap();
        assert_eq!(runtime.eval("f() + f()").unwrap(), integer(2));
        assert!(runtime.take_warnings().is_empty());
    }

    #[test]
    fn test_the_const_expression_is_evaluated_once() {
        let calls = Arc::new(AtomicU64::new(0));
        let counter = Arc::clone(&calls);
        let mut runtime = SimpleRuntime::default();
        runtime
            .register_function(NativeFunction::new(
                FunctionDefinition::new("next", Type::integer(), vec![]),
                move |_args| Ok(Value::from(counter.fetch_add(1, Ordering::SeqCst) + 1)),
            ))
            .unwrap();
        runtime.eval("const A = next()").unwrap();
        assert_eq!(runtime.eval("A + A").unwrap(), integer(2));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    // `const` functions, ADR 028 and ADR 029

    /// A runtime with a native function `tick() -> Integer` that is not `const`.
    fn runtime_with_tick() -> SimpleRuntime {
        let mut runtime = SimpleRuntime::default();
        runtime
            .register_function(NativeFunction::new(
                FunctionDefinition::new("tick", Type::integer(), vec![]),
                |_args| Ok(Value::from(1u64)),
            ))
            .unwrap();
        runtime
    }

    fn assert_non_const_call(error: &Error, name: &str) {
        assert!(
            format!("{error:?}").contains("NonConstFunctionCall"),
            "{error:?}"
        );
        assert_eq!(
            error.to_string(),
            format!("Runtime Error: Function {name} is not const and cannot be called here")
        );
    }

    #[test]
    fn test_const_def_gives_none_and_can_be_called() {
        assert_eq!(
            run("const def area(w: Integer, h: Integer) -> Integer\n  w * h\nend"),
            "None"
        );
        let source = "const def area(w: Integer, h: Integer) -> Integer\n  w * h\nend\narea(3, 4)";
        assert_eq!(run(source), "12");
    }

    #[test]
    fn test_const_def_can_call_itself_and_other_const_functions() {
        let source =
            "const def fact(n: Integer) -> Integer\n  if n <= 1 1 else n * fact(n - 1)\nend\n\
            const def twice(n: Integer) -> Integer\n  fact(n) * 2\nend\n\
            twice(4)";
        assert_eq!(run(source), "48");
    }

    #[test]
    fn test_const_def_can_call_typeof() {
        assert_eq!(
            run("const def kind(n: Integer) -> Type\n  typeof(n)\nend\nkind(1)"),
            "Integer"
        );
    }

    #[test]
    fn test_const_def_cannot_call_a_function_declared_with_def() {
        let source = "def stamp() -> Integer\n  1\nend\n\
            const def bad() -> Integer\n  stamp()\nend\n\
            bad()";
        let error = SimpleRuntime::default().eval(source).unwrap_err();
        assert_non_const_call(&error, "stamp");
    }

    #[test]
    fn test_const_def_cannot_call_a_native_function_that_is_not_const() {
        let mut runtime = runtime_with_tick();
        let error = runtime
            .eval("const def bad() -> Integer\n  tick()\nend\nbad()")
            .unwrap_err();
        assert_non_const_call(&error, "tick");
    }

    #[test]
    fn test_const_def_cannot_call_a_function_that_is_not_const_in_a_block_or_a_pipe() {
        let mut runtime = runtime_with_tick();
        runtime
            .eval("const def in_block() -> Integer\n  { tick() }\nend")
            .unwrap();
        assert_non_const_call(&runtime.eval("in_block()").unwrap_err(), "tick");
        runtime
            .eval("const def in_pipe(n: Integer) -> Integer\n  n |> tick\nend")
            .unwrap();
        // The pipe passes an argument, so the call to `tick` fails on its arity too, but the
        // const check comes first
        let error = runtime.eval("in_pipe(1)").unwrap_err();
        assert!(
            format!("{error:?}").contains("NonConstFunctionCall"),
            "{error:?}"
        );
    }

    #[test]
    fn test_the_const_check_is_made_through_the_functions_that_a_const_function_calls() {
        let source = "def stamp() -> Integer\n  1\nend\n\
            const def inner() -> Integer\n  stamp()\nend\n\
            const def outer() -> Integer\n  inner()\nend\n\
            outer()";
        let error = SimpleRuntime::default().eval(source).unwrap_err();
        assert_non_const_call(&error, "stamp");
    }

    #[test]
    fn test_the_const_check_is_made_when_the_call_runs() {
        let mut runtime = runtime_with_tick();
        // A branch that does not run gives no error, and a function can be declared later
        let source = "const def pick(flag: Boolean) -> Integer\n  if flag tick() else 0\nend\n\
            const def outer(n: Integer) -> Integer\n  inner(n)\nend\n\
            const def inner(n: Integer) -> Integer\n  n + 1\nend";
        runtime.eval(source).unwrap();
        assert_eq!(runtime.eval("pick(false)").unwrap(), integer(0));
        assert_eq!(runtime.eval("outer(1)").unwrap(), integer(2));
        assert_non_const_call(&runtime.eval("pick(true)").unwrap_err(), "tick");
    }

    #[test]
    fn test_a_def_function_can_call_const_and_other_functions() {
        let mut runtime = runtime_with_tick();
        let source = "const def area(w: Integer, h: Integer) -> Integer\n  w * h\nend\n\
            def report(w: Integer, h: Integer) -> Integer\n  tick() + area(w, h)\nend\n\
            report(2, 3)";
        assert_eq!(runtime.eval(source).unwrap(), integer(7));
    }

    #[test]
    fn test_the_const_requirement_is_restored_after_a_call_and_after_an_error() {
        let mut runtime = runtime_with_tick();
        runtime
            .eval(
                "const def ok() -> Integer\n  1\nend\n\
                const def bad() -> Integer\n  tick()\nend\n\
                def calls_ok() -> Integer\n  ok() + tick()\nend",
            )
            .unwrap();
        // Top-level code can call any function after a const call
        assert_eq!(runtime.eval("ok()").unwrap(), integer(1));
        assert_eq!(runtime.eval("tick()").unwrap(), integer(1));
        // After an error in a const call
        assert!(runtime.eval("bad()").is_err());
        assert_eq!(runtime.eval("tick()").unwrap(), integer(1));
        // A def body that calls a const function still calls other functions
        assert_eq!(runtime.eval("calls_ok()").unwrap(), integer(2));
        // A default that failed does not leave the requirement set
        runtime
            .eval("def d(t: Integer = tick()) -> Integer\n  t\nend")
            .unwrap();
        assert!(runtime.eval("d()").is_err());
        assert_eq!(runtime.eval("tick()").unwrap(), integer(1));
        assert_eq!(runtime.eval("d(t: 5)").unwrap(), integer(5));
    }

    #[test]
    fn test_const_def_reads_global_constants_but_not_global_variables() {
        let source =
            "const STEP = 2\nconst def next(n: Integer) -> Integer\n  n + STEP\nend\nnext(1)";
        assert_eq!(run(source), "3");
        let source =
            "let base = 10\nconst def plus(n: Integer) -> Integer\n  n + base\nend\nplus(1)";
        let (debug, message) = run_error(source);
        assert!(debug.contains("UnboundIdentifier"), "{debug}");
        assert_eq!(message, "Unbound identifier: base");
    }

    #[test]
    fn test_all_overloads_of_a_function_are_const_or_none_is() {
        let (debug, message) = run_error(
            "const def f(n: Integer) -> Integer\n  n\nend\ndef f(s: String) -> String\n  s\nend",
        );
        assert!(debug.contains("ConstOverloadMismatch"), "{debug}");
        assert_eq!(
            message,
            "Function f is const, so all of its overloads must be const"
        );
        let (debug, message) = run_error(
            "def f(n: Integer) -> Integer\n  n\nend\nconst def f(s: String) -> String\n  s\nend",
        );
        assert!(debug.contains("ConstOverloadMismatch"), "{debug}");
        assert_eq!(
            message,
            "Function f is not const, so none of its overloads can be const"
        );
    }

    #[test]
    fn test_the_const_check_comes_before_the_duplicate_check() {
        let (debug, _) = run_error(
            "def f(n: Integer) -> Integer\n  n\nend\nconst def f(n: Integer) -> Integer\n  n\nend",
        );
        assert!(debug.contains("ConstOverloadMismatch"), "{debug}");
        let (debug, _) = run_error(
            "const def f(n: Integer) -> Integer\n  n\nend\nconst def f(m: Integer) -> Integer\n  m\nend",
        );
        assert!(debug.contains("DuplicateOverload"), "{debug}");
    }

    #[test]
    fn test_const_overloads_can_differ_in_parameters() {
        let source = "const def show(n: Integer) -> String\n  \"integer\"\nend\n\
            const def show(s: String) -> String\n  \"string\"\nend\n\
            [show(1), show(\"a\")]";
        assert_eq!(run(source), "[\"integer\", \"string\"]");
    }

    #[test]
    fn test_the_type_of_a_const_function_shows_const() {
        let source = "const def mod(n: Integer, d: Integer) -> Integer\n  n\nend\ntypeof(mod)";
        assert_eq!(run(source), "const fn(Integer, Integer) -> Integer");
        let source = "def mod(n: Integer, d: Integer) -> Integer\n  n\nend\ntypeof(mod)";
        assert_eq!(run(source), "fn(Integer, Integer) -> Integer");
        let source = "const def show(n: Integer) -> String\n  \"i\"\nend\n\
            const def show(s: String) -> String\n  \"s\"\nend\n\
            typeof(show)";
        assert_eq!(
            run(source),
            "const fn(Integer) -> String | const fn(String) -> String"
        );
    }

    #[test]
    fn test_a_function_declared_with_const_def_is_a_declared_function() {
        let mut runtime = SimpleRuntime::default();
        runtime
            .eval("const def one() -> Integer\n  1\nend")
            .unwrap();
        let function = runtime.get_function("one").unwrap();
        assert!(function.is_declared_in_flt());
    }

    #[test]
    fn test_a_native_function_marked_const_can_be_called_from_a_const_function() {
        let mut runtime = SimpleRuntime::default();
        runtime
            .register_function(NativeFunction::new(
                FunctionDefinition::new(
                    "square",
                    Type::integer(),
                    vec![Argument::new("n", Type::integer())],
                )
                .constant(),
                |args| {
                    let n: i64 = args.get("n")?;
                    Ok(Value::from(n * n))
                },
            ))
            .unwrap();
        let source = "const def area(n: Integer) -> Integer\n  square(n)\nend\n\
            def wait(t: Integer = square(3)) -> Integer\n  t\nend\n\
            [area(3), wait(), typeof(square)]";
        assert_eq!(
            runtime.eval(source).unwrap().to_string(),
            "[9, 9, const fn(Integer) -> Integer]"
        );
    }

    #[test]
    fn test_a_native_function_is_not_const_unless_the_host_marks_it() {
        let definition = FunctionDefinition::new("f", Type::integer(), vec![]);
        assert!(!definition.is_const);
        assert!(definition.constant().is_const);
    }

    #[test]
    fn test_all_overloads_of_a_native_const_definition_have_a_const_type() {
        let definition = FunctionDefinition::new(
            "f",
            Type::integer(),
            vec![Argument::new("n", Type::integer())],
        )
        .add_overload(Type::string(), vec![Argument::new("s", Type::string())])
        .constant();
        assert_eq!(
            definition.r#type().to_string(),
            "const fn(Integer) -> Integer | const fn(String) -> String"
        );
    }

    #[test]
    fn test_a_def_cannot_add_an_overload_to_a_native_const_function() {
        let mut runtime = SimpleRuntime::default();
        let (debug, _) = {
            let error = runtime
                .eval("def typeof(v: String) -> String\n  v\nend")
                .unwrap_err();
            (format!("{error:?}"), error.to_string())
        };
        assert!(debug.contains("NameAlreadyBound"), "{debug}");
    }

    #[test]
    fn test_a_function_type_is_equal_only_if_both_are_const() {
        let plain = FunctionType::new(vec![Type::integer()], Type::integer());
        assert_ne!(plain, plain.clone().constant());
        assert_eq!(plain.clone().constant(), plain.clone().constant());
        assert_eq!(
            plain.clone().constant().to_string(),
            "const fn(Integer) -> Integer"
        );
        let mut runtime = SimpleRuntime::default();
        runtime
            .eval("const def f(n: Integer) -> Integer\n  n\nend\ndef g(n: Integer) -> Integer\n  n\nend")
            .unwrap();
        let f = runtime.get_function("f").unwrap();
        let g = runtime.get_function("g").unwrap();
        assert!(Type::Function(plain.clone().constant()).accepts(&Value::Function(f.clone())));
        assert!(!Type::Function(plain.clone()).accepts(&Value::Function(f)));
        assert!(Type::Function(plain.clone()).accepts(&Value::Function(g.clone())));
        assert!(!Type::Function(plain.constant()).accepts(&Value::Function(g)));
    }

    // Pattern matching (ADR 030)

    #[test]
    fn test_a_pattern_runs_for_its_value_and_the_typed_name_for_the_others() {
        let foo = "def foo(i: Integer) -> Integer\n  i * 2\nend\n\
            def foo(0) -> Integer\n  1\nend\n";
        assert_eq!(run(&format!("{foo}[foo(0), foo(3)]")), "[1, 6]");
        // The order of the `def`s does not matter
        let foo = "def foo(0) -> Integer\n  1\nend\n\
            def foo(i: Integer) -> Integer\n  i * 2\nend\n";
        assert_eq!(run(&format!("{foo}[foo(0), foo(3)]")), "[1, 6]");
    }

    #[test]
    fn test_a_pattern_is_the_narrowest_overload() {
        let source = "def f(n: Number) -> String\n  \"number\"\nend\n\
            def f(i: Integer) -> String\n  \"integer\"\nend\n\
            def f(0) -> String\n  \"zero\"\nend\n\
            def g(x: Any) -> String\n  \"any\"\nend\n\
            def g(0) -> String\n  \"zero\"\nend\n\
            def h(x: Integer | String) -> String\n  \"union\"\nend\n\
            def h(0) -> String\n  \"zero\"\nend\n\
            [f(0), f(1), f(1.0), g(0), g(\"a\"), h(0), h(1), h(\"a\")]";
        assert_eq!(
            run(source),
            "[\"zero\", \"integer\", \"number\", \"zero\", \"any\", \"zero\", \"union\", \"union\"]"
        );
    }

    #[test]
    fn test_a_pattern_matches_by_type_and_by_value() {
        let (debug, message) = run_error("def foo(2) -> String\n  \"two\"\nend\nfoo(2.0)");
        assert!(debug.contains("ArgumentTypeMismatch"), "{debug}");
        assert_eq!(message, "Argument 1 of foo expects 2, found 2.0");
        let (debug, message) = run_error("def foo(2.0) -> String\n  \"two\"\nend\nfoo(2)");
        assert!(debug.contains("ArgumentTypeMismatch"), "{debug}");
        assert_eq!(message, "Argument 1 of foo expects 2.0, found 2");
        let source = "def foo(2) -> String\n  \"integer\"\nend\n\
            def foo(2.0) -> String\n  \"number\"\nend\n[foo(2), foo(2.0)]";
        assert_eq!(run(source), "[\"integer\", \"number\"]");
    }

    #[test]
    fn test_each_kind_of_pattern_matches_its_literal() {
        let source = "def a(2.5) -> Integer\n  1\nend\n\
            def b(\"x\") -> Integer\n  2\nend\n\
            def c(true) -> Integer\n  3\nend\n\
            def d(None) -> Integer\n  4\nend\n\
            def e(:k) -> Integer\n  5\nend\n\
            [a(2.5), b(\"x\"), c(true), d(None), e(:k)]";
        assert_eq!(run(source), "[1, 2, 3, 4, 5]");
        for call in ["a(2.6)", "b(\"y\")", "c(false)", "d(1)", "e(:j)"] {
            let source = format!(
                "def a(2.5) -> Integer\n  1\nend\n\
                def b(\"x\") -> Integer\n  2\nend\n\
                def c(true) -> Integer\n  3\nend\n\
                def d(None) -> Integer\n  4\nend\n\
                def e(:k) -> Integer\n  5\nend\n{call}"
            );
            let (debug, _) = run_error(&source);
            assert!(debug.contains("ArgumentTypeMismatch"), "{call}: {debug}");
        }
    }

    #[test]
    fn test_a_negative_pattern_matches_by_type_and_by_value() {
        let source = "def sign(-1) -> String\n  \"minus one\"\nend\n\
            def sign(n: Integer) -> String\n  \"other\"\nend\n\
            [sign(-1), sign(1), sign(0)]";
        assert_eq!(run(source), "[\"minus one\", \"other\", \"other\"]");
        let source = "def f(-2.5) -> String\n  \"a\"\nend\n\
            def f(n: Number) -> String\n  \"b\"\nend\n[f(-2.5), f(2.5), f(-2.0)]";
        assert_eq!(run(source), "[\"a\", \"b\", \"b\"]");
        let (_, message) = run_error("def foo(-1) -> Integer\n  1\nend\nfoo(-1.0)");
        assert_eq!(message, "Argument 1 of foo expects -1, found -1.0");
        let (_, message) = run_error("def foo(-1) -> Integer\n  1\nend\nfoo(1)");
        assert_eq!(message, "Argument 1 of foo expects -1, found 1");
        let source = "def foo(-1) -> Integer\n  1\nend\ndef foo(1) -> Integer\n  2\nend\n\
            [foo(-1), foo(1)]";
        assert_eq!(run(source), "[1, 2]");
        let source = "def foo(-1) -> Integer\n  1\nend\ndef bar(-2.5) -> Integer\n  1\nend\n\
            [typeof(foo), typeof(bar)]";
        assert_eq!(run(source), "[fn(-1) -> Integer, fn(-2.5) -> Integer]");
    }

    #[test]
    fn test_a_failed_pattern_names_its_position_and_the_value() {
        let (_, message) = run_error("def foo(0) -> Integer\n  1\nend\nfoo(1)");
        assert_eq!(message, "Argument 1 of foo expects 0, found 1");
        let (_, message) = run_error("def foo(0) -> Integer\n  1\nend\nfoo(\"a\")");
        assert_eq!(message, "Argument 1 of foo expects 0, found \"a\"");
        let (_, message) = run_error("def foo(s: String, 0) -> Integer\n  1\nend\nfoo(\"a\", 1)");
        assert_eq!(message, "Argument 2 of foo expects 0, found 1");
    }

    #[test]
    fn test_a_pattern_counts_as_one_more_check_for_the_closest_overload() {
        // The second overload passes its first check, so it is closer
        let source = "def foo(0, s: String) -> Integer\n  1\nend\n\
            def foo(n: Integer, s: Integer) -> Integer\n  2\nend\nfoo(1, \"x\")";
        let (debug, message) = run_error(source);
        assert!(debug.contains("ArgumentTypeMismatch"), "{debug}");
        assert_eq!(message, "Argument s of foo expects Integer, found String");
        // Both fail at the first argument
        let source = "def foo(0, a: String) -> Integer\n  1\nend\n\
            def foo(1, a: String) -> Integer\n  2\nend\nfoo(2, \"x\")";
        let (debug, message) = run_error(source);
        assert!(debug.contains("NoMatchingOverload"), "{debug}");
        assert_eq!(message, "No overload of foo accepts (Integer, String)");
    }

    #[test]
    fn test_patterns_in_several_parameters_and_with_other_parameters() {
        let source = "def add(0, 0) -> String\n  \"both\"\nend\n\
            def add(0, y: Integer) -> String\n  \"first\"\nend\n\
            def add(x: Integer, y: Integer) -> String\n  \"none\"\nend\n\
            [add(0, 0), add(0, 5), add(5, 0)]";
        assert_eq!(run(source), "[\"both\", \"first\", \"none\"]");
        let source = "def scale(0, factor: Integer = 1) -> Integer\n  factor\nend\n\
            def scale(n: Integer, factor: Integer = 1) -> Integer\n  n * factor\nend\n\
            [scale(0, factor: 7), scale(2, factor: 7), scale(2)]";
        assert_eq!(run(source), "[7, 14, 2]");
        let source = "def f(0, *rest: Any) -> Array\n  rest\nend\n\
            def f(n: Integer, *rest: Any) -> Array\n  []\nend\n[f(0, 1, 2), f(5, 1, 2)]";
        assert_eq!(run(source), "[[1, 2], []]");
    }

    #[test]
    fn test_a_recursive_function_ends_on_its_patterns() {
        let source = "def fib(0) -> Integer\n  0\nend\n\
            def fib(1) -> Integer\n  1\nend\n\
            def fib(n: Integer) -> Integer\n  fib(n - 1) + fib(n - 2)\nend\nfib(10)";
        assert_eq!(run(source), "55");
    }

    #[test]
    fn test_a_pattern_is_part_of_the_parameter_signature() {
        let (debug, _) =
            run_error("def foo(0) -> Integer\n  1\nend\ndef foo(0) -> Integer\n  2\nend");
        assert!(debug.contains("DuplicateOverload"), "{debug}");
        // Only the return type differs
        let (debug, _) =
            run_error("def foo(0) -> Integer\n  1\nend\ndef foo(0) -> String\n  \"a\"\nend");
        assert!(debug.contains("DuplicateOverload"), "{debug}");
        // A pattern and a typed name, and an integer and a number pattern, are different
        assert_eq!(
            run("def foo(0) -> Integer\n  1\nend\ndef foo(i: Integer) -> Integer\n  2\nend"),
            "None"
        );
        assert_eq!(
            run("def foo(0) -> Integer\n  1\nend\ndef foo(0.0) -> Integer\n  2\nend"),
            "None"
        );
    }

    #[test]
    fn test_a_const_def_can_have_patterns() {
        let source = "const def fact(0) -> Integer\n  1\nend\n\
            const def fact(n: Integer) -> Integer\n  n * fact(n - 1)\nend\nfact(5)";
        assert_eq!(run(source), "120");
        let (debug, _) = run_error(
            "const def f(0) -> Integer\n  1\nend\ndef f(n: Integer) -> Integer\n  n\nend",
        );
        assert!(debug.contains("ConstOverloadMismatch"), "{debug}");
        let (debug, _) = run_error(
            "def f(0) -> Integer\n  1\nend\nconst def f(n: Integer) -> Integer\n  n\nend",
        );
        assert!(debug.contains("ConstOverloadMismatch"), "{debug}");
    }

    #[test]
    fn test_the_type_of_a_function_shows_its_patterns() {
        let source = "def foo(i: Integer) -> Integer\n  i * 2\nend\n\
            def foo(0) -> Integer\n  1\nend\ntypeof(foo)";
        assert_eq!(run(source), "fn(Integer) -> Integer | fn(0) -> Integer");
        let source = "def f(0, s: String, k: Integer = 1) -> None\nend\ntypeof(f)";
        assert_eq!(run(source), "fn(0, String, k: Integer) -> None");
        let source = "def a(2.5) -> None\nend\ndef b(\"x\") -> None\nend\n\
            def c(true) -> None\nend\ndef d(None) -> None\nend\ndef e(:k) -> None\nend\n\
            [typeof(a), typeof(b), typeof(c), typeof(d), typeof(e)]";
        assert_eq!(
            run(source),
            "[fn(2.5) -> None, fn(\"x\") -> None, fn(true) -> None, fn(None) -> None, fn(:k) -> None]"
        );
    }

    // Tail calls, ADR 031

    #[test]
    fn test_tail_calls_run_in_constant_stack() {
        // Without tail calls, 100_000 calls need far more than this stack
        let handle = std::thread::Builder::new()
            .stack_size(1 << 20)
            .spawn(|| {
                run("def count(n: Integer, acc: Integer = 0) -> Integer\n  if n == 0 { acc } else { count(n - 1, acc: acc + 1) }\nend\ncount(100_000)")
            })
            .unwrap();
        assert_eq!(handle.join().unwrap(), "100000");
    }

    #[test]
    fn test_tail_calls_close_their_scopes() {
        let mut runtime = SimpleRuntime::default();
        runtime
            .eval("def down(n: Integer) -> Integer\n  if n == 0 { 0 } else { let m = n - 1; { down(m) } }\nend\ndown(1000)")
            .unwrap();
        assert!(runtime.frames.is_empty());
        assert_eq!(runtime.call_base, 0);
        assert_eq!(runtime.calls, 0);
    }

    #[test]
    fn test_an_error_in_a_chain_of_tail_calls_leaves_the_runtime_usable() {
        let mut runtime = SimpleRuntime::default();
        let error = runtime
            .eval("def down(n: Integer) -> Integer\n  if n == 0 { 1 / 0 } else { down(n - 1) }\nend\ndown(1000)")
            .expect_err("1 / 0 should fail");
        assert!(
            format!("{error:?}").starts_with("RuntimeError("),
            "{error:?}"
        );
        assert!(runtime.frames.is_empty());
        assert_eq!(runtime.call_base, 0);
        assert_eq!(runtime.calls, 0);
        assert!(!runtime.require_const);
        assert!(runtime.visibility == Visibility::Open);
        assert_eq!(runtime.eval("1 + 1").unwrap().to_string(), "2");
    }

    #[test]
    fn test_tail_call_checks_run_from_the_last_call_to_the_first() {
        // a(2) calls b(1), which calls a(0). a's check changes 0 to 0.0, so b's check fails.
        let source = "def a(n: Integer) -> Number\n  if n == 0 { 0 } else { b(n - 1) }\nend\ndef b(n: Integer) -> Integer\n  a(n - 1)\nend\na(2)";
        let (variant, message) = run_error(source);
        assert!(
            variant.starts_with("RuntimeError(ReturnTypeMismatch"),
            "{variant}"
        );
        assert_eq!(message, "Function b returned Number, expected Integer");
    }

    #[test]
    fn test_tail_call_checks_of_the_same_type_name_the_inner_function() {
        let source = "def inner() -> String\n  1\nend\ndef middle() -> String\n  inner()\nend\ndef outer() -> String\n  middle()\nend\nouter()";
        let (_, message) = run_error(source);
        assert_eq!(message, "Function inner returned Integer, expected String");
    }

    #[test]
    fn test_tail_calls_raise_the_errors_of_a_call() {
        let (variant, _) = run_error("def f() -> Integer\n  g()\nend\nf()");
        assert!(
            variant.starts_with("RuntimeError(UndefinedFunction"),
            "{variant}"
        );
        let (variant, _) = run_error("def f(x: Integer) -> Integer\n  x(1)\nend\nf(1)");
        assert!(variant.starts_with("RuntimeError(NotCallable"), "{variant}");
        let (variant, _) = run_error(
            "def f(n: Integer) -> Integer\n  g(\"a\")\nend\ndef g(n: Integer) -> Integer\n  n\nend\nf(1)",
        );
        assert!(
            variant.starts_with("RuntimeError(ArgumentTypeMismatch"),
            "{variant}"
        );
    }

    #[test]
    fn test_a_tail_call_to_an_overload_runs_that_overload() {
        let source = "def f(0) -> Symbol\n  :zero\nend\ndef f(s: String) -> Symbol\n  :string\nend\ndef f(n: Integer) -> Symbol\n  if n > 5 { f(\"x\") } else { f(n - 1) }\nend\n[f(3), f(7)]";
        assert_eq!(run(source), "[:zero, :string]");
    }
}

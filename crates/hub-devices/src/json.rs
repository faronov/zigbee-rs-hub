//! `json!` as `serde_json::json!` builds it (the same `Value`, keys,
//! order, evaluation order and panics), with two out-of-line calls where
//! serde_json's expansion inlines its code at every use: [`insert`] for an
//! object member (the key's `String`, the map insert, the drop of a
//! replaced value) and [`value`] for a value (`to_value` and its
//! `unwrap`). About 68 KB less firmware in zrh-gw03 (some 1 000 members).
//! The firmware's crates use it instead of serde_json's
//! (tools/firmware-clippy); tests may use either. The macro is
//! serde_json's (`json_internal!`, MIT OR Apache-2.0) with these two calls
//! as the only change.

pub use serde_json::{Map, Value, to_value};

/// One member of a `json!` object: `object.insert(key.into(), value)`.
#[doc(hidden)]
#[inline(never)]
pub fn insert<K: Into<String>>(object: &mut Map<String, Value>, key: K, value: Value) {
    object.insert(key.into(), value);
}

/// A member's or element's value: `to_value(v).unwrap()`.
#[doc(hidden)]
#[inline(never)]
pub fn value<T: serde::Serialize + ?Sized>(v: &T) -> Value {
    to_value(v).unwrap()
}

/// Construct a `serde_json::Value` from a JSON literal, as
/// `serde_json::json!` (see the module).
#[macro_export]
macro_rules! json {
    ($($json:tt)+) => {
        $crate::json_internal!($($json)+)
    };
}

#[macro_export]
#[doc(hidden)]
macro_rules! json_internal {
    // Array: the elements so far, then the rest.
    (@array [$($elems:expr,)*]) => {
        ::std::vec![$($elems,)*]
    };
    (@array [$($elems:expr),*]) => {
        ::std::vec![$($elems),*]
    };
    (@array [$($elems:expr,)*] null $($rest:tt)*) => {
        $crate::json_internal!(@array [$($elems,)* $crate::json_internal!(null)] $($rest)*)
    };
    (@array [$($elems:expr,)*] true $($rest:tt)*) => {
        $crate::json_internal!(@array [$($elems,)* $crate::json_internal!(true)] $($rest)*)
    };
    (@array [$($elems:expr,)*] false $($rest:tt)*) => {
        $crate::json_internal!(@array [$($elems,)* $crate::json_internal!(false)] $($rest)*)
    };
    (@array [$($elems:expr,)*] [$($array:tt)*] $($rest:tt)*) => {
        $crate::json_internal!(@array [$($elems,)* $crate::json_internal!([$($array)*])] $($rest)*)
    };
    (@array [$($elems:expr,)*] {$($map:tt)*} $($rest:tt)*) => {
        $crate::json_internal!(@array [$($elems,)* $crate::json_internal!({$($map)*})] $($rest)*)
    };
    (@array [$($elems:expr,)*] $next:expr, $($rest:tt)*) => {
        $crate::json_internal!(@array [$($elems,)* $crate::json_internal!($next),] $($rest)*)
    };
    (@array [$($elems:expr,)*] $last:expr) => {
        $crate::json_internal!(@array [$($elems,)* $crate::json_internal!($last)])
    };
    (@array [$($elems:expr),*] , $($rest:tt)*) => {
        $crate::json_internal!(@array [$($elems,)*] $($rest)*)
    };
    (@array [$($elems:expr),*] $unexpected:tt $($rest:tt)*) => {
        $crate::json_unexpected!($unexpected)
    };

    // Object: the object, the key being munched, the rest (twice: the copy
    // names an unexpected token in errors).
    (@object $object:ident () () ()) => {};
    (@object $object:ident [$($key:tt)+] ($value:expr) , $($rest:tt)*) => {
        $crate::json::insert(&mut $object, ($($key)+), $value);
        $crate::json_internal!(@object $object () ($($rest)*) ($($rest)*));
    };
    (@object $object:ident [$($key:tt)+] ($value:expr) $unexpected:tt $($rest:tt)*) => {
        $crate::json_unexpected!($unexpected);
    };
    (@object $object:ident [$($key:tt)+] ($value:expr)) => {
        $crate::json::insert(&mut $object, ($($key)+), $value);
    };
    (@object $object:ident ($($key:tt)+) (: null $($rest:tt)*) $copy:tt) => {
        $crate::json_internal!(@object $object [$($key)+] ($crate::json_internal!(null)) $($rest)*);
    };
    (@object $object:ident ($($key:tt)+) (: true $($rest:tt)*) $copy:tt) => {
        $crate::json_internal!(@object $object [$($key)+] ($crate::json_internal!(true)) $($rest)*);
    };
    (@object $object:ident ($($key:tt)+) (: false $($rest:tt)*) $copy:tt) => {
        $crate::json_internal!(@object $object [$($key)+] ($crate::json_internal!(false)) $($rest)*);
    };
    (@object $object:ident ($($key:tt)+) (: [$($array:tt)*] $($rest:tt)*) $copy:tt) => {
        $crate::json_internal!(@object $object [$($key)+] ($crate::json_internal!([$($array)*])) $($rest)*);
    };
    (@object $object:ident ($($key:tt)+) (: {$($map:tt)*} $($rest:tt)*) $copy:tt) => {
        $crate::json_internal!(@object $object [$($key)+] ($crate::json_internal!({$($map)*})) $($rest)*);
    };
    (@object $object:ident ($($key:tt)+) (: $value:expr , $($rest:tt)*) $copy:tt) => {
        $crate::json_internal!(@object $object [$($key)+] ($crate::json_internal!($value)) , $($rest)*);
    };
    (@object $object:ident ($($key:tt)+) (: $value:expr) $copy:tt) => {
        $crate::json_internal!(@object $object [$($key)+] ($crate::json_internal!($value)));
    };
    (@object $object:ident ($($key:tt)+) (:) $copy:tt) => {
        $crate::json_internal!();
    };
    (@object $object:ident ($($key:tt)+) () $copy:tt) => {
        $crate::json_internal!();
    };
    (@object $object:ident () (: $($rest:tt)*) ($colon:tt $($copy:tt)*)) => {
        $crate::json_unexpected!($colon);
    };
    (@object $object:ident ($($key:tt)*) (, $($rest:tt)*) ($comma:tt $($copy:tt)*)) => {
        $crate::json_unexpected!($comma);
    };
    (@object $object:ident () (($key:expr) : $($rest:tt)*) $copy:tt) => {
        $crate::json_internal!(@object $object ($key) (: $($rest)*) (: $($rest)*));
    };
    (@object $object:ident ($($key:tt)*) (: $($unexpected:tt)+) $copy:tt) => {
        $crate::json_expect_expr_comma!($($unexpected)+);
    };
    (@object $object:ident ($($key:tt)*) ($tt:tt $($rest:tt)*) $copy:tt) => {
        $crate::json_internal!(@object $object ($($key)* $tt) ($($rest)*) ($($rest)*));
    };

    // Values.
    (null) => {
        $crate::json::Value::Null
    };
    (true) => {
        $crate::json::Value::Bool(true)
    };
    (false) => {
        $crate::json::Value::Bool(false)
    };
    ([]) => {
        $crate::json::Value::Array(::std::vec![])
    };
    ([ $($tt:tt)+ ]) => {
        $crate::json::Value::Array($crate::json_internal!(@array [] $($tt)+))
    };
    ({}) => {
        $crate::json::Value::Object($crate::json::Map::new())
    };
    ({ $($tt:tt)+ }) => {
        $crate::json::Value::Object({
            let mut object = $crate::json::Map::new();
            $crate::json_internal!(@object object () ($($tt)+) ($($tt)+));
            object
        })
    };
    // Any Serialize type: numbers, strings, struct literals, variables etc.
    ($other:expr) => {
        $crate::json::value(&$other)
    };
}

#[macro_export]
#[doc(hidden)]
macro_rules! json_unexpected {
    () => {};
}

#[macro_export]
#[doc(hidden)]
macro_rules! json_expect_expr_comma {
    ($e:expr , $($tt:tt)*) => {};
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    /// Every form `serde_json::json!` takes gives the same value here:
    /// nested objects and arrays, literals, trailing commas, keys as
    /// literals, idents' values and expressions, a repeated key (the last
    /// wins), and members evaluated in order (key, then value).
    #[test]
    fn same_values_as_serde_json() {
        let name = String::from("hub");
        let key = String::from("k");
        let n: Option<u8> = None;
        let mut order = Vec::new();
        let mut log = |s: &'static str| {
            order.push(s);
            s
        };
        let ours: Value = crate::json!({
            "name": name,
            "list": [1, -2, 3.5, "x", null, true, false, [], {}, [{"a": [null]}]],
            (key.as_str()): {"nested": {"deep": n}},
            key.clone(): 7u64,
            "dup": 1,
            "dup": 2,
            (log("k1")): log("v1"),
            (log("k2")): log("v2"),
            "trailing": [1, 2,],
        });
        assert_eq!(order, ["k1", "v1", "k2", "v2"]);
        let mut order = Vec::new();
        let mut log = |s: &'static str| {
            order.push(s);
            s
        };
        let theirs: Value = serde_json::json!({
            "name": name,
            "list": [1, -2, 3.5, "x", null, true, false, [], {}, [{"a": [null]}]],
            (key.as_str()): {"nested": {"deep": n}},
            key.clone(): 7u64,
            "dup": 1,
            "dup": 2,
            (log("k1")): log("v1"),
            (log("k2")): log("v2"),
            "trailing": [1, 2,],
        });
        assert_eq!(order, ["k1", "v1", "k2", "v2"]);
        assert_eq!(ours, theirs);
        assert_eq!(ours.to_string(), theirs.to_string());
        assert_eq!(crate::json!(null), serde_json::json!(null));
        assert_eq!(crate::json!([]), serde_json::json!([]));
        assert_eq!(crate::json!({}), serde_json::json!({}));
        assert_eq!(crate::json!("s"), serde_json::json!("s"));
        assert_eq!(crate::json!(1.5f32), serde_json::json!(1.5f32));
    }
}

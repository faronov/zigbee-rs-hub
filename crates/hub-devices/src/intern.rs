//! One copy of what many devices hold alike.
//!
//! Every device of a model resolves to equal entity definitions, and so do
//! devices of different models for the generic entities they share
//! (link quality, identify, temperature …): [`DefTable`] keeps each
//! distinct definition once and the devices' entities point at it. Short
//! texts devices repeat (configure op keys and results, part names,
//! diagnostic counter names) are [`Sym`]s: one shared copy of each text.

use std::borrow::Borrow;
use std::fmt;
use std::ops::Deref;
use std::sync::{Arc, Mutex};

use crate::model::EntityDef;

/// An interned text: every `Sym` of one text shares its copy. One
/// pointer (the text's length is in the shared copy): devices hold many
/// (configure op keys and results, part and counter names).
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Sym(Arc<Box<str>>);

/// The texts in use, sorted, and the size after the last purge.
static SYMS: Mutex<(Vec<Arc<Box<str>>>, usize)> = Mutex::new((Vec::new(), 0));

impl Sym {
    /// The shared copy of `s`.
    pub fn new(s: &str) -> Self {
        let mut t = SYMS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (v, kept) = &mut *t;
        match v.binary_search_by(|x| (***x).cmp(s)) {
            Ok(i) => Self(v[i].clone()),
            Err(i) => {
                let a: Arc<Box<str>> = Arc::new(Box::from(s));
                v.insert(i, a.clone());
                // Texts no longer used go once the table doubled.
                if v.len() >= 2 * (*kept).max(32) {
                    v.retain(|x| Arc::strong_count(x) > 1);
                    *kept = v.len();
                }
                Self(a)
            }
        }
    }

    /// The text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Deref for Sym {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl Borrow<str> for Sym {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for Sym {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl From<&str> for Sym {
    fn from(s: &str) -> Self {
        Self::new(s)
    }
}

impl From<String> for Sym {
    fn from(s: String) -> Self {
        Self::new(&s)
    }
}

impl From<&String> for Sym {
    fn from(s: &String) -> Self {
        Self::new(s)
    }
}

impl PartialEq<str> for Sym {
    fn eq(&self, o: &str) -> bool {
        self.as_str() == o
    }
}

impl PartialEq<&str> for Sym {
    fn eq(&self, o: &&str) -> bool {
        self.as_str() == *o
    }
}

impl fmt::Debug for Sym {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&*self.0, f)
    }
}

impl fmt::Display for Sym {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&*self.0, f)
    }
}

impl serde::Serialize for Sym {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}

impl<'de> serde::Deserialize<'de> for Sym {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = std::borrow::Cow::<'de, str>::deserialize(d)?;
        Ok(Self::new(&s))
    }
}

/// The distinct entity definitions in use, sorted by `(key, ep)`.
#[derive(Debug, Default)]
pub struct DefTable {
    defs: Vec<Arc<EntityDef>>,
}

fn order(d: &EntityDef) -> (&str, Option<u8>) {
    (d.key.as_str(), d.ep)
}

impl DefTable {
    /// The kept definition equal to `def` (kept from now on if none is).
    pub fn intern(&mut self, def: Arc<EntityDef>) -> Arc<EntityDef> {
        let at = self.defs.partition_point(|d| order(d) < order(&def));
        if let Some(d) = self.defs[at..]
            .iter()
            .take_while(|d| order(d) == order(&def))
            .find(|d| Arc::ptr_eq(d, &def) || ***d == *def)
        {
            return d.clone();
        }
        self.defs.insert(at, def.clone());
        def
    }

    /// Whether a definition equal to `def` is kept.
    pub fn holds(&self, def: &Arc<EntityDef>) -> bool {
        let at = self.defs.partition_point(|d| order(d) < order(def));
        let mut same = self.defs[at..].iter();
        same.by_ref()
            .take_while(|d| order(d) == order(def))
            .any(|d| **d == **def)
    }

    /// Forgets the definitions no entity uses any more.
    pub fn purge(&mut self) {
        self.defs.retain(|d| Arc::strong_count(d) > 1);
    }

    /// Distinct definitions kept.
    pub fn len(&self) -> usize {
        self.defs.len()
    }

    /// Nothing kept.
    pub fn is_empty(&self) -> bool {
        self.defs.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_has_one_copy() {
        let a = Sym::new("bind:1:0006");
        let b = Sym::from(String::from("bind:1:0006"));
        assert!(Arc::ptr_eq(&a.0, &b.0));
        assert_eq!(a, "bind:1:0006");
        assert!(Sym::new("a") < Sym::new("b"));
        let j = serde_json::to_string(&a).unwrap();
        assert_eq!(j, r#""bind:1:0006""#);
        let back: Sym = serde_json::from_str(&j).unwrap();
        assert!(Arc::ptr_eq(&a.0, &back.0));
    }
    use crate::expr::{NativeExpr, Value};
    use crate::model::Platform;

    fn temp(ep: u8) -> EntityDef {
        let mut e = EntityDef::new("temperature", Platform::Sensor);
        e.ep = Some(ep);
        e.unit = Some("°C".into());
        e
    }

    #[test]
    fn equal_definitions_share_one_copy() {
        let mut t = DefTable::default();
        let a = t.intern(Arc::new(temp(1)));
        let b = t.intern(Arc::new(temp(1)));
        assert!(Arc::ptr_eq(&a, &b));
        // Another endpoint, another unit: other definitions.
        let c = t.intern(Arc::new(temp(2)));
        let mut f = temp(1);
        f.unit = Some("°F".into());
        let d = t.intern(Arc::new(f));
        assert!(!Arc::ptr_eq(&a, &c) && !Arc::ptr_eq(&a, &d));
        assert_eq!(t.len(), 3);
        drop((b, c, d));
        t.purge();
        assert_eq!(t.len(), 1, "only the one still used");
        drop(a);
        t.purge();
        assert!(t.is_empty());
    }

    #[test]
    fn native_expressions_compare_by_name_and_parameter() {
        let with = |name, p| {
            let mut e = temp(1);
            e.value.transforms.from = Some(NativeExpr::with_param(name, p, |c| c.x.clone()));
            e
        };
        assert_eq!(with("bit", 1), with("bit", 1));
        assert_ne!(with("bit", 1), with("bit", 2));
        assert_ne!(with("bit", 1), with("other", 1));
        let mut t = DefTable::default();
        let a = t.intern(Arc::new(with("bit", 1)));
        assert!(Arc::ptr_eq(&a, &t.intern(Arc::new(with("bit", 1)))));
        // Expressions without an identity are only equal to themselves.
        let e = crate::testutil::expr::compile("x + 1").unwrap();
        let mut x = temp(1);
        x.value.transforms.from = Some(e.clone());
        let mut y = temp(1);
        y.value.transforms.from = Some(e);
        assert_eq!(x, y);
        let mut z = temp(1);
        z.value.transforms.from = Some(crate::testutil::expr::compile("x + 1").unwrap());
        assert_ne!(x, z);
        let _ = Value::Null;
    }
}

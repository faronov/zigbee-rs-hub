//! One copy of each entity definition the devices use.
//!
//! Every device of a model resolves to equal entity definitions, and so do
//! devices of different models for the generic entities they share
//! (link quality, identify, temperature …). The engine keeps each distinct
//! definition once and the devices' entities point at it.

use std::sync::Arc;

use crate::model::EntityDef;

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

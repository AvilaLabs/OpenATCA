//! Documented configuration keys (**core**, B1). A net's configuration check reads each numeric
//! range from a [`KeyDoc`], and the handbook's adaptation table is written from the same rows, so
//! the check and the document cannot differ. Times and distances keep the unit of the field.

/// One end of a key's allowed range.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Bound {
    /// No limit on this side.
    Unbounded,
    /// The value itself is allowed.
    Incl(f64),
    /// The value itself is refused.
    Excl(f64),
    /// Limited by another key of the same configuration (named here); the check compares the
    /// two fields itself, [`KeyDoc::admits`] does not.
    Field(&'static str),
}

/// What a configuration key is, the range its check allows and what it does.
// A7.2: cold struct (a const table of documentation), size guard waived.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeyDoc {
    /// The key as the refusal names it.
    pub name: &'static str,
    /// The Rust type of the field.
    pub ty: &'static str,
    pub unit: &'static str,
    pub min: Bound,
    pub max: Bound,
    pub purpose: &'static str,
    /// Further conditions the check applies to this key besides the range; empty if none.
    pub also: &'static str,
}

fn above(bound: Bound, v: f64) -> bool {
    match bound {
        Bound::Incl(m) => v >= m,
        Bound::Excl(m) => v > m,
        Bound::Unbounded | Bound::Field(_) => true,
    }
}

fn below(bound: Bound, v: f64) -> bool {
    match bound {
        Bound::Incl(m) => v <= m,
        Bound::Excl(m) => v < m,
        Bound::Unbounded | Bound::Field(_) => true,
    }
}

impl KeyDoc {
    /// True when `v` is finite and inside the range of this key (a [`Bound::Field`] side is not
    /// tested here).
    pub fn admits(&self, v: f64) -> bool {
        v.is_finite() && above(self.min, v) && below(self.max, v)
    }

    /// `Ok` when [`KeyDoc::admits`] the value, else the refusal: the name of the key.
    pub fn require(&self, v: f64) -> Result<(), &'static str> {
        if self.admits(v) {
            Ok(())
        } else {
            Err(self.name)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const K: KeyDoc = KeyDoc {
        name: "k",
        ty: "f64",
        unit: "",
        min: Bound::Excl(0.0),
        max: Bound::Incl(10.0),
        purpose: "",
        also: "",
    };

    // REQ: OA-SAF-025
    #[test]
    fn a_range_includes_or_excludes_each_end_as_stated() {
        assert!(K.admits(10.0));
        assert!(!K.admits(10.000_000_000_000_002));
        assert!(K.admits(f64::MIN_POSITIVE));
        assert!(!K.admits(0.0));
        assert_eq!(K.require(0.0), Err("k"));
        assert_eq!(K.require(5.0), Ok(()));
        let lo = KeyDoc {
            min: Bound::Incl(2.0),
            max: Bound::Excl(5.0),
            ..K
        };
        assert!(lo.admits(2.0) && !lo.admits(1.999_999_999_999_999_8));
        assert!(lo.admits(4.999_999_999_999_999) && !lo.admits(5.0));
    }

    // REQ: OA-SAF-025
    #[test]
    fn a_value_that_is_not_finite_is_never_admitted() {
        let open = KeyDoc {
            min: Bound::Unbounded,
            max: Bound::Unbounded,
            ..K
        };
        assert!(open.admits(-1.0e300));
        assert!(!open.admits(f64::NAN));
        assert!(!open.admits(f64::INFINITY));
        assert!(!open.admits(f64::NEG_INFINITY));
    }

    // REQ: OA-SAF-025
    #[test]
    fn a_bound_set_by_another_key_is_left_to_the_check() {
        let linked = KeyDoc {
            min: Bound::Field("a"),
            max: Bound::Field("b"),
            ..K
        };
        assert!(linked.admits(-5.0) && linked.admits(1.0e9));
    }
}

//! The composition algebra: fragments, the ⊕ fold, and its laws.
//!
//! This is the executable form of the contract in the crate root docs. Everything
//! here is pure; the laws at the bottom are property-tested, and the fold is the
//! single operation that will subsume `HoistedResources`, `dedup_resource_blocks`
//! and the `MERGE_KEY_PREFIX` rename/fold machinery once the differential corpus
//! proves byte-identical output.

use crate::{Address, MergeClass, Scope, Span};
use std::collections::{BTreeMap, BTreeSet};

/// One grant edge: (member, role, canonicalized condition). Grants form a set —
/// their merge is union, and no conflict state exists.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct GrantEdge {
    pub member: String,
    pub role: String,
    /// Canonical rendering of the condition, empty when absent.
    pub condition: String,
    /// `"import-id"` declared on this binding, empty when absent. Not part of
    /// the binding's identity: the emitter reconciles an edge declared with
    /// and without an id into one resource, and refuses two different ids.
    pub import_id: String,
    /// How the member is written to HCL when the interface of an organization's estate gave part of
    /// it: the text with the reference where the fold holds the literal. Empty when the
    /// member is written as it is. Not part of the binding's identity, like `import_id`:
    /// the label hashes `member`, and the emitter reconciles the two.
    pub rendered_member: String,
    /// The same for the role.
    pub rendered_role: String,
}

/// How an entity's body is written to HCL where that differs from what the fold judges:
/// a reference in place of a value the interface of an organization's estate gave. Every check reads
/// the body; only the emission reads this.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rendering {
    /// The attribute body in the same shape, strings differing only where a value was
    /// spliced: a whole value as an `!expr`-tagged expression, text with the reference
    /// inside it.
    pub attrs: Option<serde_yaml::Value>,
    /// A grant map's scope pin as it is written, when the pin read an interface value.
    pub scope: Option<String>,
}

/// A resource body in canonical form. Canonical equality — not byte equality — is
/// what idempotence is defined over (formatting differences are not conflicts).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    /// Additive IAM-style body.
    Grant(BTreeSet<GrantEdge>),
    /// Everything else: canonicalized attribute value.
    Attrs(serde_yaml::Value),
}

/// An entity with provenance. ⊕ unions provenance, so every conflict can name all
/// of its origins.
#[derive(Debug, Clone, PartialEq)]
pub struct Entity {
    pub addr: Address,
    pub scope: Scope,
    pub body: Body,
    pub provenance: Vec<Span>,
    /// Structural position (enclosing folder labels, outermost first). Meaningful
    /// for `Scope::Node` types — a project must reference its parent folder at
    /// emission, so for those types it is part of what ⊕ compares: the same address
    /// under two different nodes is a conflict. Intrinsic-scope types ignore it; ⊕
    /// keeps the first occurrence's.
    pub node_path: Vec<String>,
    /// How the body is written where that differs from the body (a value of an organization's estate
    /// as a reference). `None` when it is written as it is; ⊕ keeps the first.
    pub rendering: Option<Rendering>,
}

/// A conflict is a value, not an early error: merge is total, transpile fails
/// iff the folded result contains any ⊥ — which reports every conflict at once.
#[derive(Debug, Clone, PartialEq)]
pub struct Conflict {
    pub addr: Address,
    /// All disagreeing definitions with their provenance.
    pub candidates: Vec<Candidate>,
}

/// One definition of a conflicting address: what it says, where it stands, and every
/// site that wrote exactly that.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub body: Body,
    /// The enclosing nodes of a `Scope::Node` entity, outermost first; empty for an
    /// intrinsic-scope type, whose position is provenance only.
    pub position: Vec<String>,
    pub provenance: Vec<Span>,
}

impl Candidate {
    fn of(e: Entity) -> Self {
        // a grant map with a scope pin is refused for the node it stands under
        let position = if pinned_grant(&e.addr).is_some() { e.node_path.clone() } else { position(&e).to_vec() };
        Candidate { body: e.body, position, provenance: e.provenance }
    }
}

/// The scope pin and the member of a grant map that names its own scope
/// (`bucket = "logs"` beside the members): `("bucket=logs", "group:a@example.com")`.
/// `None` for every other address — a grant on the node it is written in carries that
/// node in its address, and a grant on the organization or the billing account none.
pub fn pinned_grant(addr: &Address) -> Option<(&str, &str)> {
    addr.label.split_once(crate::pipeline::GRANT_SCOPE_SEP).filter(|(prefix, _)| prefix.contains('='))
}

/// The innermost project of a structural position, by its label.
pub fn enclosing_project(node_path: &[String]) -> Option<&str> {
    node_path.iter().rev().find_map(|step| step.strip_prefix("project:"))
}

/// The part of an entity's structural position that belongs to its identity: the
/// enclosing nodes for a type that lives where it is written, nothing otherwise.
pub fn position(e: &Entity) -> &[String] {
    if e.scope == Scope::Node {
        &e.node_path
    } else {
        &[]
    }
}

/// A structural position as a message names it: `folder "a" / project "p"`, or
/// `the top level`.
pub fn position_text(position: &[String]) -> String {
    if position.is_empty() {
        return "the top level".to_string();
    }
    position
        .iter()
        .map(|step| match step.split_once(':') {
            Some((kind, label)) => format!("{} \"{}\"", kind, label),
            None => format!("\"{}\"", step),
        })
        .collect::<Vec<_>>()
        .join(" / ")
}

impl Conflict {
    /// Whether every candidate has the same body, so the definitions disagree only in
    /// the node they stand under.
    pub fn is_positional(&self) -> bool {
        self.candidates.windows(2).all(|w| w[0].body == w[1].body)
    }

    /// The conflict in one line, naming every site: disagreeing bodies, one body
    /// under several parents, or one pinned grant map under several projects.
    pub fn message(&self) -> String {
        let site = |s: &Span| format!("{}:{}", s.file, s.line);
        if let (Some((pin, member)), true) = (pinned_grant(&self.addr), self.candidates.iter().all(|c| matches!(c.body, Body::Grant(_)))) {
            let places: Vec<String> = self
                .candidates
                .iter()
                .map(|c| format!("under {} ({})", position_text(&c.position), c.provenance.iter().map(site).collect::<Vec<_>>().join(", ")))
                .collect();
            format!(
                "{} `{}`, member {}: the grant map is declared under different projects — {}; a grant map that names its scope is written through the provider of the project it stands in, and one binding is written once, so declare it in one of them",
                self.addr.tf_type,
                pin,
                member,
                places.join(", ")
            )
        } else if self.is_positional() {
            let places: Vec<String> = self
                .candidates
                .iter()
                .map(|c| format!("under {} ({})", position_text(&c.position), c.provenance.iter().map(site).collect::<Vec<_>>().join(", ")))
                .collect();
            format!(
                "{}.{}: declared under {} different parents — {}; one address is one resource, so give each its own label",
                self.addr.tf_type,
                self.addr.label,
                self.candidates.len(),
                places.join(", ")
            )
        } else {
            let sites: Vec<String> = self.candidates.iter().flat_map(|c| c.provenance.iter().map(site)).collect();
            format!("{}.{}: {} disagreeing definitions — {}", self.addr.tf_type, self.addr.label, self.candidates.len(), sites.join(", "))
        }
    }
}

/// The fold's codomain: per address, either a merged entity or an absorbed conflict.
#[derive(Debug, Clone, PartialEq)]
pub enum Slot {
    Ok(Entity),
    Bottom(Conflict),
}

/// A fragment's resource layer. (The parameter layer lives with the front-ends;
/// its priority semantics are in the crate root docs.)
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Fragment {
    pub entities: BTreeMap<Address, Entity>,
}

/// The type table: merge class + intrinsic scope per resource type. Schema-driven
/// in production (never name heuristics); explicit in tests.
pub trait TypeTable {
    fn merge_class(&self, tf_type: &str) -> MergeClass;
    fn scope(&self, tf_type: &str) -> Scope;
}

/// Add one definition to a conflict: its sites join the candidate that says the same
/// thing in the same position, or it becomes a candidate of its own.
fn absorb(c: &mut Conflict, candidate: Candidate) {
    match c.candidates.iter_mut().find(|k| k.body == candidate.body && k.position == candidate.position) {
        Some(known) => known.provenance.extend(candidate.provenance),
        None => c.candidates.push(candidate),
    }
}

/// ⊕ on two slots of the same address.
fn merge_slot(class: MergeClass, a: Slot, b: Slot) -> Slot {
    match (a, b) {
        // ⊥ absorbs, accumulating provenance from the other side.
        (Slot::Bottom(mut c), Slot::Ok(e)) | (Slot::Ok(e), Slot::Bottom(mut c)) => {
            absorb(&mut c, Candidate::of(e));
            Slot::Bottom(c)
        }
        (Slot::Bottom(mut c1), Slot::Bottom(c2)) => {
            for candidate in c2.candidates {
                absorb(&mut c1, candidate);
            }
            Slot::Bottom(c1)
        }
        (Slot::Ok(mut ea), Slot::Ok(mut eb)) => match class {
            MergeClass::Grant => {
                // Union of edges — additive, conflict-free by construction.
                let (mut ga, gb) = match (ea.body, eb.body) {
                    (Body::Grant(a), Body::Grant(b)) => (a, b),
                    (a, b) => {
                        // Grant-typed address carrying non-grant bodies: conflict.
                        let position = if ea.scope == Scope::Node { ea.node_path } else { Vec::new() };
                        let mut c = Conflict {
                            addr: ea.addr,
                            candidates: vec![Candidate { body: a, position: position.clone(), provenance: ea.provenance }],
                        };
                        absorb(&mut c, Candidate { body: b, position, provenance: eb.provenance });
                        return Slot::Bottom(c);
                    }
                };
                // A grant map with a scope pin has one address wherever it stands, and
                // the emitter writes it through the provider of the project around it:
                // under two projects it is one binding with two providers, which the
                // first declaration would decide.
                if pinned_grant(&ea.addr).is_some() && enclosing_project(&ea.node_path) != enclosing_project(&eb.node_path) {
                    ea.body = Body::Grant(ga);
                    eb.body = Body::Grant(gb);
                    let mut c = Conflict { addr: ea.addr.clone(), candidates: vec![Candidate::of(ea)] };
                    absorb(&mut c, Candidate::of(eb));
                    return Slot::Bottom(c);
                }
                ga.extend(gb);
                ea.body = Body::Grant(ga);
                ea.provenance.extend(eb.provenance);
                ea.rendering = ea.rendering.take().or(eb.rendering);
                Slot::Ok(ea)
            }
            MergeClass::Entity => {
                // Flat lattice: canonical-equal in the same position is idempotent,
                // anything else is ⊥. The position counts because the emitter derives
                // the parent and the provider from it: one address under two nodes is
                // two resources, and keeping the first would drop the other.
                if ea.body == eb.body && position(&ea) == position(&eb) {
                    ea.provenance.extend(eb.provenance);
                    ea.rendering = ea.rendering.take().or(eb.rendering);
                    Slot::Ok(ea)
                } else {
                    let addr = ea.addr.clone();
                    Slot::Bottom(Conflict { addr, candidates: vec![Candidate::of(ea), Candidate::of(eb)] })
                }
            }
        },
    }
}

/// The folded result of composing any number of fragments.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Folded {
    pub slots: BTreeMap<Address, Slot>,
}

impl Folded {
    pub fn conflicts(&self) -> Vec<&Conflict> {
        self.slots
            .values()
            .filter_map(|s| match s {
                Slot::Bottom(c) => Some(c),
                _ => None,
            })
            .collect()
    }
}

/// F ⊕ G, pointwise over addresses. Total; never fails.
pub fn compose(table: &dyn TypeTable, mut acc: Folded, frag: &Fragment) -> Folded {
    for (addr, entity) in &frag.entities {
        let class = table.merge_class(&addr.tf_type);
        let incoming = Slot::Ok(entity.clone());
        let slot = match acc.slots.remove(addr) {
            None => incoming,
            Some(existing) => merge_slot(class, existing, incoming),
        };
        acc.slots.insert(addr.clone(), slot);
    }
    acc
}

/// Fold a whole list of fragments. The laws below guarantee the result does not
/// depend on the order of the list (up to provenance multiset ordering).
pub fn fold(table: &dyn TypeTable, frags: &[Fragment]) -> Folded {
    frags.iter().fold(Folded::default(), |acc, f| compose(table, acc, f))
}

// ---------------------------------------------------------------------------
// Observational equivalence: what the laws are stated over. Provenance is a
// multiset (order irrelevant); slots must agree on bodies/conflict candidate sets.
// ---------------------------------------------------------------------------

#[cfg(test)]
pub(crate) fn obs_eq(a: &Folded, b: &Folded) -> bool {
    if a.slots.len() != b.slots.len() {
        return false;
    }
    a.slots.iter().all(|(addr, sa)| match (sa, b.slots.get(addr)) {
        (Slot::Ok(ea), Some(Slot::Ok(eb))) => {
            ea.body == eb.body && position(ea) == position(eb) && sorted(&ea.provenance) == sorted(&eb.provenance)
        }
        (Slot::Bottom(ca), Some(Slot::Bottom(cb))) => {
            let mut xa: Vec<(&Body, &Vec<String>)> = ca.candidates.iter().map(|c| (&c.body, &c.position)).collect();
            let mut xb: Vec<(&Body, &Vec<String>)> = cb.candidates.iter().map(|c| (&c.body, &c.position)).collect();
            xa.sort_by_key(|b| format!("{:?}", b));
            xb.sort_by_key(|b| format!("{:?}", b));
            xa == xb
        }
        _ => false,
    })
}

#[cfg(test)]
fn sorted(spans: &[Span]) -> Vec<Span> {
    let mut v = spans.to_vec();
    v.sort();
    v
}

// ---------------------------------------------------------------------------
// Property tests: the laws, executable.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod laws {
    use super::*;
    use proptest::prelude::*;

    struct TestTable;
    impl TypeTable for TestTable {
        fn merge_class(&self, tf_type: &str) -> MergeClass {
            if tf_type.contains("iam_member") {
                MergeClass::Grant
            } else {
                MergeClass::Entity
            }
        }
        fn scope(&self, tf_type: &str) -> Scope {
            if tf_type.contains("organization") {
                Scope::Org
            } else {
                Scope::Node
            }
        }
    }

    prop_compose! {
        fn arb_fragment()(entries in proptest::collection::vec((0..4u8, 0..2u8, 0..100u32), 0..6))
            -> Fragment
        {
            let mut f = Fragment::default();
            for (label, kind, seed) in entries {
                let tf_type = if kind == 0 { "google_organization_iam_member" } else { "google_widget" };
                let addr = Address { tf_type: tf_type.into(), label: format!("l{}", label) };
                // deterministic body from seed via a tiny strategy sample
                let body = if kind == 0 {
                    let mut s = BTreeSet::new();
                    if seed % 3 != 0 { s.insert(GrantEdge{member: format!("m{}", seed % 2), role: format!("r{}", seed % 3), ..Default::default()}); }
                    Body::Grant(s)
                } else {
                    Body::Attrs(serde_yaml::Value::Number(((seed % 3) as u64).into()))
                };
                let entity = Entity {
                    // a third of the entities stand under a folder, so the laws are
                    // tested over positions as well as bodies
                    node_path: if seed % 4 == 0 { vec!["folder:p".to_string()] } else { Vec::new() },
                    addr: addr.clone(),
                    scope: TestTable.scope(tf_type),
                    body,
                    provenance: vec![Span { file: format!("f{}", seed % 5), line: seed }],
                    rendering: None,
                };
                // last-in-fragment wins within one fragment (a fragment is a map)
                f.entities.insert(addr, entity);
            }
            f
        }
    }

    proptest! {
        /// (F ⊕ G) ⊕ H ≈ F ⊕ (G ⊕ H)
        #[test]
        fn associativity(f in arb_fragment(), g in arb_fragment(), h in arb_fragment()) {
            let t = TestTable;
            let left = compose(&t, compose(&t, fold(&t, std::slice::from_ref(&f)), &g), &h);
            let gh = fold(&t, &[g, h]);
            let mut right = fold(&t, &[f]);
            for (addr, slot) in gh.slots {
                let class = t.merge_class(&addr.tf_type);
                let merged = match right.slots.remove(&addr) {
                    None => slot,
                    Some(existing) => super::merge_slot(class, existing, slot),
                };
                right.slots.insert(addr, merged);
            }
            prop_assert!(obs_eq(&left, &right), "\nleft:  {:#?}\nright: {:#?}", left, right);
        }

        /// F ⊕ G ≈ G ⊕ F
        #[test]
        fn commutativity(f in arb_fragment(), g in arb_fragment()) {
            let t = TestTable;
            let ab = fold(&t, &[f.clone(), g.clone()]);
            let ba = fold(&t, &[g, f]);
            prop_assert!(obs_eq(&ab, &ba), "\nab: {:#?}\nba: {:#?}", ab, ba);
        }

        /// F ⊕ F ≈ F — deep-equal dedup is a law, not a special case.
        #[test]
        fn idempotence(f in arb_fragment()) {
            let t = TestTable;
            let once = fold(&t, std::slice::from_ref(&f));
            let twice = fold(&t, &[f.clone(), f]);
            // provenance doubles; bodies and conflict sets must not change
            prop_assert_eq!(once.slots.len(), twice.slots.len());
            for (addr, s1) in &once.slots {
                match (s1, &twice.slots[addr]) {
                    (Slot::Ok(a), Slot::Ok(b)) => prop_assert_eq!(&a.body, &b.body),
                    (Slot::Bottom(_), Slot::Bottom(_)) => {}
                    _ => prop_assert!(false, "slot kind changed under self-merge"),
                }
            }
        }

        /// F ⊕ ε ≈ F
        #[test]
        fn unit(f in arb_fragment()) {
            let t = TestTable;
            let folded = fold(&t, &[f.clone(), Fragment::default()]);
            prop_assert!(obs_eq(&folded, &fold(&t, &[f])));
        }

        /// Permuting the fragment list never changes the observable result —
        /// the theorem that retires "include order matters".
        #[test]
        fn order_free(mut frags in proptest::collection::vec(arb_fragment(), 0..5), seed in 0..1000u32) {
            let t = TestTable;
            let base = fold(&t, &frags);
            // deterministic shuffle
            let n = frags.len();
            if n > 1 {
                for i in 0..n {
                    let j = (seed as usize + i * 7) % n;
                    frags.swap(i, j);
                }
            }
            let shuffled = fold(&t, &frags);
            prop_assert!(obs_eq(&base, &shuffled));
        }

        /// One address under two nodes is ⊥ whatever the bodies say, and the same
        /// declaration reached twice in one position folds.
        #[test]
        fn position_is_compared(under in 0..3u8, again in 0..3u8) {
            let t = TestTable;
            let at = |n: u8, line: u32| {
                let addr = Address { tf_type: "google_widget".into(), label: "w".into() };
                let entity = Entity {
                    node_path: if n == 0 { Vec::new() } else { vec![format!("folder:f{}", n)] },
                    addr: addr.clone(),
                    scope: Scope::Node,
                    body: Body::Attrs(serde_yaml::Value::Number(1u64.into())),
                    provenance: vec![Span { file: "f.satz".into(), line }],
                    rendering: None,
                };
                Fragment { entities: BTreeMap::from([(addr, entity)]) }
            };
            let folded = fold(&t, &[at(under, 1), at(again, 2)]);
            prop_assert_eq!(folded.conflicts().is_empty(), under == again);
        }

        /// ⊥ absorbs: once an address conflicts, further deep-equal contributions
        /// never un-conflict it.
        #[test]
        fn bottom_absorbs(f in arb_fragment(), g in arb_fragment(), h in arb_fragment()) {
            let t = TestTable;
            let fg = fold(&t, &[f.clone(), g.clone()]);
            let fgh = fold(&t, &[f, g, h]);
            for (addr, slot) in &fg.slots {
                if matches!(slot, Slot::Bottom(_)) {
                    prop_assert!(matches!(fgh.slots.get(addr), Some(Slot::Bottom(_))),
                        "conflict at {:?} disappeared after composing more", addr);
                }
            }
        }
    }
}

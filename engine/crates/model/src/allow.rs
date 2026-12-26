//! The caller's rule for what may be sent.

use crate::request::Included;
use glob::{MatchOptions, Pattern};
use hypertrial_contracts::Digest;
use std::collections::BTreeSet;
use std::fmt;

const OPTIONS: MatchOptions = MatchOptions {
    case_sensitive: true,
    require_literal_separator: true,
    require_literal_leading_dot: true,
};

type Predicate = Box<dyn Fn(&Included) -> bool + Send + Sync>;

/// Decides which declared inclusions a request may carry. The default rule allows a request that declares nothing,
/// and refuses every declared path or record. A caller grants access with path globs, a predicate, or both.
///
/// A path is accepted when it is repository-relative (not absolute, no `..` component) and either matches one of the
/// globs or the predicate accepts it. A record is accepted only by the predicate. Glob syntax: `*` and `?` do not
/// cross `/`, and `**` as a whole component matches any number of components.
///
/// The check is lexical. It reads the path text and does not resolve symbolic links, so a link inside an allowed
/// directory can name a file outside it. Callers must open declared sources without following symbolic links, and must
/// never read a path the rule did not see. A `*` or `**` does not match a component that starts with `.` unless the
/// pattern writes the dot.
#[derive(Default)]
pub struct AllowRule {
    patterns: Vec<Pattern>,
    predicate: Option<Predicate>,
    bodies: Option<BTreeSet<Digest>>,
}

impl AllowRule {
    /// A rule that allows only path inclusions matching one of `globs`.
    pub fn with_globs(globs: &[&str]) -> Result<Self, AllowError> {
        let patterns = globs
            .iter()
            .map(|glob| {
                Pattern::new(glob).map_err(|_| AllowError {
                    pattern: (*glob).to_owned(),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            patterns,
            predicate: None,
            bodies: None,
        })
    }

    /// Adds a predicate that may accept any inclusion, path or record, in addition to the globs.
    pub fn with_predicate(
        mut self,
        predicate: impl Fn(&Included) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.predicate = Some(Box::new(predicate));
        self
    }

    /// Restricts the existing source policy to these exact encoded provider
    /// bodies. An empty set denies all bodies, including text-only messages.
    pub fn restrict_bodies(mut self, bodies: BTreeSet<Digest>) -> Self {
        self.bodies = Some(match self.bodies {
            Some(previous) => previous.intersection(&bodies).copied().collect(),
            None => bodies,
        });
        self
    }

    pub(crate) fn permits_body(&self, bytes: &[u8]) -> bool {
        self.bodies
            .as_ref()
            .is_none_or(|pins| pins.contains(&Digest::of_bytes(bytes)))
    }

    /// Checks every declared inclusion. Returns the first one the rule refuses.
    pub fn check(&self, inclusions: &[Included]) -> Result<(), Included> {
        match inclusions.iter().find(|inclusion| !self.accepts(inclusion)) {
            Some(refused) => Err(refused.clone()),
            None => Ok(()),
        }
    }

    fn accepts(&self, inclusion: &Included) -> bool {
        let by_predicate = self
            .predicate
            .as_ref()
            .is_some_and(|predicate| predicate(inclusion));
        match inclusion {
            Included::Path(path) => {
                is_repository_relative(path)
                    && (by_predicate
                        || self
                            .patterns
                            .iter()
                            .any(|pattern| pattern.matches_with(path, OPTIONS)))
            }
            Included::Record(_) => by_predicate,
        }
    }
}

fn is_repository_relative(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.chars().any(char::is_control)
        && path.split('/').all(|component| component != "..")
}

impl fmt::Debug for AllowRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AllowRule")
            .field(
                "patterns",
                &self
                    .patterns
                    .iter()
                    .map(Pattern::as_str)
                    .collect::<Vec<_>>(),
            )
            .field("predicate", &self.predicate.is_some())
            .finish()
    }
}

/// A glob that does not parse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowError {
    pattern: String,
}

impl fmt::Display for AllowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid path pattern: {}", self.pattern)
    }
}

impl std::error::Error for AllowError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(p: &str) -> Included {
        Included::Path(p.to_owned())
    }

    #[test]
    fn the_default_rule_allows_a_request_that_declares_nothing() {
        assert!(AllowRule::default().check(&[]).is_ok());
    }

    #[test]
    fn the_default_rule_refuses_every_declared_path() {
        assert_eq!(
            AllowRule::default().check(&[path("src/a.py")]),
            Err(path("src/a.py"))
        );
    }

    #[test]
    fn double_star_crosses_directories_and_single_star_does_not() {
        let rule = AllowRule::with_globs(&["src/**/*.py", "docs/*.md"]).expect("globs");
        assert!(rule.check(&[path("src/a/b/c.py")]).is_ok());
        assert!(rule.check(&[path("src/c.py")]).is_ok());
        assert!(rule.check(&[path("docs/readme.md")]).is_ok());
        assert!(rule.check(&[path("docs/nested/readme.md")]).is_err());
        assert!(rule.check(&[path("src/c.txt")]).is_err());
    }

    #[test]
    fn absolute_paths_and_parent_components_are_refused_under_any_glob() {
        let rule = AllowRule::with_globs(&["**"]).expect("globs");
        assert!(rule.check(&[path("/etc/passwd")]).is_err());
        assert!(rule.check(&[path("src/../../etc/passwd")]).is_err());
        assert!(rule.check(&[path("src\\..\\x")]).is_err());
        assert!(rule.check(&[path("")]).is_err());
        assert!(rule.check(&[path("src/a.py")]).is_ok());
    }

    #[test]
    fn a_record_is_allowed_only_by_the_predicate() {
        let rule = AllowRule::with_globs(&["**"]).expect("globs");
        let record = Included::Record(hypertrial_contracts::RecordId::new("c-1").expect("id"));
        assert!(rule.check(std::slice::from_ref(&record)).is_err());
        let rule = rule.with_predicate(|inclusion| matches!(inclusion, Included::Record(_)));
        assert!(rule.check(&[record]).is_ok());
    }

    #[test]
    fn the_first_refused_inclusion_is_the_one_reported() {
        let rule = AllowRule::with_globs(&["src/**"]).expect("globs");
        assert_eq!(
            rule.check(&[path("src/a.py"), path("secrets/k"), path("other/x")]),
            Err(path("secrets/k"))
        );
    }

    #[test]
    fn a_bad_glob_is_refused_with_its_text() {
        let error = AllowRule::with_globs(&["src/["]).expect_err("unclosed class");
        assert_eq!(error.to_string(), "invalid path pattern: src/[");
    }
}

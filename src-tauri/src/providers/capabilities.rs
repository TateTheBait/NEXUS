//! Provider capability contract.
//!
//! Every provider declares, per location, how it supports each operation.
//! The frontend uses this to show, disable or explain operations; it must
//! never assume a capability that is not declared here.

use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    ListDirectory,
    MetadataRetrieval,
    CreateDirectory,
    ReadFile,
    WriteFile,
    Upload,
    Download,
    Copy,
    Move,
    Rename,
    Delete,
    Search,
    RecursiveScan,
    FilePreview,
    FileWatching,
    Permissions,
    SymbolicLinks,
    Checksums,
    VersionHistory,
    QuotaInformation,
    ServerSideCopy,
    AtomicOperations,
    MetadataModification,
    ResumableTransfers,
}

impl Capability {
    pub const ALL: [Capability; 24] = [
        Capability::ListDirectory,
        Capability::MetadataRetrieval,
        Capability::CreateDirectory,
        Capability::ReadFile,
        Capability::WriteFile,
        Capability::Upload,
        Capability::Download,
        Capability::Copy,
        Capability::Move,
        Capability::Rename,
        Capability::Delete,
        Capability::Search,
        Capability::RecursiveScan,
        Capability::FilePreview,
        Capability::FileWatching,
        Capability::Permissions,
        Capability::SymbolicLinks,
        Capability::Checksums,
        Capability::VersionHistory,
        Capability::QuotaInformation,
        Capability::ServerSideCopy,
        Capability::AtomicOperations,
        Capability::MetadataModification,
        Capability::ResumableTransfers,
    ];
}

/// How a capability is supported at a given location.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "level", rename_all = "snake_case")]
pub enum Support {
    /// The storage system performs the operation itself.
    Native,
    /// NEXUS emulates the operation (e.g. copy + verify + delete for a move).
    Managed { note: String },
    /// Declared by the contract but not yet implemented in NEXUS.
    Planned { note: String },
    /// The storage system cannot do this.
    Unsupported { reason: String },
}

impl Support {
    pub fn managed(note: impl Into<String>) -> Self { Support::Managed { note: note.into() } }
    pub fn planned(note: impl Into<String>) -> Self { Support::Planned { note: note.into() } }
    pub fn unsupported(reason: impl Into<String>) -> Self { Support::Unsupported { reason: reason.into() } }
    pub fn is_available(&self) -> bool { matches!(self, Support::Native | Support::Managed { .. }) }
}

/// A complete capability declaration. Construction requires every capability
/// to be declared so a provider cannot silently forget one.
#[derive(Debug, Clone, Serialize)]
pub struct CapabilitySet(BTreeMap<Capability, Support>);

impl CapabilitySet {
    /// Build from a function that must answer for every capability.
    pub fn from_fn(mut f: impl FnMut(Capability) -> Support) -> Self {
        Self(Capability::ALL.iter().map(|c| (*c, f(*c))).collect())
    }

    pub fn get(&self, c: Capability) -> &Support {
        // from_fn guarantees every key is present
        &self.0[&c]
    }

    pub fn set(&mut self, c: Capability, s: Support) { self.0.insert(c, s); }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_capability_is_declared() {
        let set = CapabilitySet::from_fn(|_| Support::Native);
        for c in Capability::ALL {
            assert_eq!(set.get(c), &Support::Native);
        }
        assert_eq!(set.0.len(), Capability::ALL.len());
    }

    #[test]
    fn availability() {
        assert!(Support::Native.is_available());
        assert!(Support::managed("x").is_available());
        assert!(!Support::planned("x").is_available());
        assert!(!Support::unsupported("x").is_available());
    }

    #[test]
    fn serializes_with_level_tag() {
        let json = serde_json::to_value(Support::unsupported("no links")).unwrap();
        assert_eq!(json["level"], "unsupported");
        assert_eq!(json["reason"], "no links");
    }
}

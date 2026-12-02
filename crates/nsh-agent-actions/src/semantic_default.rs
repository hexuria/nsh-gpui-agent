//! Clean-upstream semantic-scene implementations.

use nsh_testing::agent::{Model, RemoteScene};

use crate::{SemanticNode, SemanticScene};

impl SemanticScene for Model {
    fn semantic_tree(&self) -> Result<Vec<SemanticNode>, String> {
        crate::semantic_upstream::upstream_semantic_tree(self)
    }
}

impl SemanticScene for RemoteScene {
    fn semantic_tree(&self) -> Result<Vec<SemanticNode>, String> {
        crate::semantic_upstream::upstream_semantic_tree(self)
    }
}

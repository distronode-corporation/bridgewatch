// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

//! The optional Rhai hook that replaces the built-in icon-state rules.
//!
//! Rules 1 to 7 are the opinion bridgewatch ships with. They will not fit every
//! estate, and the alternative to a hook is a settings pane full of half-rules,
//! so a watch may hand the whole decision to a script instead.
//!
//! The script is given the [`PipelineView`] as a map and returns an icon-state
//! name. It is sandboxed: the module resolver is disabled so `import` cannot
//! reach a file, `eval` is disabled, and both the operation count and the call
//! depth are capped, so a runaway script stalls one verdict rather than the
//! tray.
//!
//! ```
//! use bridgewatch_core::verdict::VerdictScript;
//!
//! let script = VerdictScript::from_source(
//!     r#"
//!     if pipeline.deploy == "live" && pipeline.failures.is_empty() {
//!         "deployed"
//!     } else if pipeline.failures.is_empty() {
//!         "running"
//!     } else {
//!         "failed"
//!     }
//!     "#,
//! )
//! .expect("compiles");
//! # let _ = script;
//! ```

use std::io::Read as _;
use std::path::Path;

use super::PipelineView;
use super::icon::IconState;

/// The maximum number of Rhai operations one verdict may spend.
///
/// Generous for a decision over a few dozen jobs, small enough that an
/// accidental infinite loop is caught in microseconds.
pub const MAX_OPERATIONS: u64 = 250_000;

/// The maximum call depth a verdict script may reach.
pub const MAX_CALL_LEVELS: usize = 16;

/// The longest verdict script that is compiled, in bytes.
pub const MAX_SOURCE_BYTES: usize = 256 * 1024;

/// Why a verdict script did not produce a state.
#[derive(Debug, thiserror::Error)]
pub enum ScriptError {
    /// The script could not be read from disk.
    #[error("cannot read verdict script {path}: {source}")]
    Io {
        /// The path that could not be read.
        path: String,
        /// The underlying error.
        #[source]
        source: std::io::Error,
    },
    /// The script is longer than [`MAX_SOURCE_BYTES`].
    #[error("verdict script is longer than {} KiB", MAX_SOURCE_BYTES / 1024)]
    TooLong,
    /// The script does not compile.
    #[error("verdict script does not compile: {0}")]
    Compile(String),
    /// The script failed at run time, or exceeded a sandbox limit.
    #[error("verdict script failed: {0}")]
    Runtime(String),
    /// The script returned something that is not an icon-state name.
    #[error(
        "verdict script returned {returned:?}, which is not one of: unknown, failed, deployed_with_failure, deployed, running, canceled, parked_gate, succeeded_no_deploy"
    )]
    BadReturn {
        /// What the script actually returned.
        returned: String,
    },
}

/// A compiled verdict script.
#[derive(Debug)]
pub struct VerdictScript {
    engine: rhai::Engine,
    ast: rhai::AST,
}

impl VerdictScript {
    /// Compile a script from source.
    pub fn from_source(source: &str) -> Result<Self, ScriptError> {
        if source.len() > MAX_SOURCE_BYTES {
            return Err(ScriptError::TooLong);
        }
        let engine = sandboxed_engine();
        let ast = engine
            .compile(source)
            .map_err(|e| ScriptError::Compile(e.to_string()))?;
        Ok(Self { engine, ast })
    }

    /// Compile a script from a file. A leading `~` is expanded.
    pub fn from_path(path: &Path) -> Result<Self, ScriptError> {
        let path = crate::config::expand_tilde(path);
        let unreadable = |source| ScriptError::Io {
            path: path.display().to_string(),
            source,
        };
        // One byte more than fits, so a file that is too long is known without
        // reading the rest of it. Its length first: that byte can be in the
        // middle of a character, which would read as a file that is not UTF-8.
        let mut bytes = Vec::new();
        std::fs::File::open(&path)
            .and_then(|file| {
                file.take(MAX_SOURCE_BYTES as u64 + 1)
                    .read_to_end(&mut bytes)
            })
            .map_err(unreadable)?;
        if bytes.len() > MAX_SOURCE_BYTES {
            return Err(ScriptError::TooLong);
        }
        let source = String::from_utf8(bytes)
            .map_err(|e| unreadable(std::io::Error::new(std::io::ErrorKind::InvalidData, e)))?;
        Self::from_source(&source)
    }

    /// Run the script over one pipeline.
    ///
    /// The view is bound as `pipeline`, and also as `p` for brevity.
    pub fn evaluate(&self, view: &PipelineView) -> Result<IconState, ScriptError> {
        // A view is plain data (strings, numbers, lists, maps keyed by strings).
        let dynamic = rhai::serde::to_dynamic(view).expect("a view marshals");
        let mut scope = rhai::Scope::new();
        scope.push_constant("pipeline", dynamic.clone());
        scope.push_constant("p", dynamic);

        let result: rhai::Dynamic = self
            .engine
            .eval_ast_with_scope(&mut scope, &self.ast)
            .map_err(|e| ScriptError::Runtime(e.to_string()))?;

        let returned = result
            .into_string()
            .map_err(|actual| ScriptError::BadReturn {
                returned: actual.to_string(),
            })?;
        IconState::parse(&returned).ok_or(ScriptError::BadReturn { returned })
    }
}

/// An engine with the sandbox applied.
///
/// ⛔ Rhai's default engine DOES reach the filesystem. It has no `open`/`read`
/// function, which is what made "no filesystem" look true, but its default
/// module resolver is `FileModuleResolver`: `import "/path/to/x" as x;` reads
/// that file off disk and RUNS it, inside a process holding a GitLab token and
/// pointed at a path the user's own config file names. The resolver is replaced
/// with [`rhai::module_resolvers::DummyModuleResolver`], which refuses every
/// import, so there is no path from a script to a file at all.
///
/// The rest is belt to that braces: `eval` off, so a script cannot build code at
/// run time, and hard caps on work and recursion.
fn sandboxed_engine() -> rhai::Engine {
    let mut engine = rhai::Engine::new();
    engine.set_module_resolver(rhai::module_resolvers::DummyModuleResolver::new());
    engine.set_max_operations(MAX_OPERATIONS);
    engine.set_max_call_levels(MAX_CALL_LEVELS);
    engine.set_max_expr_depths(64, 64);
    engine.set_max_string_size(64 * 1024);
    engine.set_max_array_size(4096);
    engine.set_max_map_size(4096);
    engine.disable_symbol("eval");
    engine.on_print(|_| {});
    engine.on_debug(|_, _, _| {});
    engine
}

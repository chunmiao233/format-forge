//! Path validation, recursive input enumeration, and output target mapping.
//!
//! This module aggregates the startup path checks, batch walking, and batch
//! mapping/collision APIs used by every format-forge entry point.

pub mod mapping;
pub mod validate;
pub mod walk;

pub use mapping::{
    BatchTarget, CollisionReport, MappingError, NormalizedRelativePath, SingleTarget,
    TargetKind, TargetMapping, detect_batch_collisions, map_batch_directory_target,
    map_batch_file_target, map_batch_target,
};
pub use validate::{
    MERGE_MAX_INPUTS, MERGE_MIN_INPUTS, OutputFamily, ValidatedFileOutput,
    ValidatedOutputDirectory, ValidatedSplitOutputTarget, extension_matches_ascii,
    has_pdf_extension, prepare_batch_output_root, prepare_file_output,
    prepare_merge_operation, prepare_single_file_operation, prepare_split_output_target,
    validate_batch_output_root, validate_file_output, validate_input_directory,
    validate_input_root, validate_merge_inputs, validate_merge_operation,
    validate_merge_pdf_input, validate_output_extension, validate_output_file_suffix,
    validate_single_file_operation, validate_single_input, validate_split_output_target,
};
pub use walk::{
    WalkFile, WalkIssue, WalkOutcome, WalkReport, extension_matches_ascii_ignore_case,
    walk_directory, walk_directory_with_extensions,
};

#![allow(unused_imports, dead_code)]
#[cfg(not(test))]
compile_error!("archive_test_only");
include!("../../src/bin/wtn-credit.rs");

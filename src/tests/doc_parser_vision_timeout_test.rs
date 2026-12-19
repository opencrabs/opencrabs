//! The bounded vision read behind parse_document (#3387): a hanging provider
//! stream degrades the page to Unread keeping its render, and a read that
//! finishes in time still maps through.

use crate::brain::tools::doc_parser_pdf::VisionRead;
use crate::brain::tools::doc_parser_vision::read_rendered_bounded;
use crate::brain::tools::error::{Result, ToolError};
use crate::brain::tools::r#trait::ToolResult;
use std::path::PathBuf;
use std::time::Duration;

/// A vision read that never comes back is bounded: the page degrades to
/// Unread keeping its render, instead of wedging the whole call (#3387).
#[tokio::test]
async fn a_hanging_vision_read_degrades_to_unread_keeping_the_render() {
    let image = PathBuf::from("/tmp/page_0001.png");
    let never = std::future::pending::<Result<ToolResult>>();
    let read = read_rendered_bounded(never, image.clone(), 1, Duration::from_millis(5)).await;
    match read {
        VisionRead::Unread { error, rendered } => {
            assert!(error.contains("timed out"), "{error}");
            assert_eq!(rendered, Some(image));
        }
        other => panic!("a hanging read should degrade to Unread, got {other:?}"),
    }
}

/// A read that finishes in time still maps through: success becomes Read,
/// so the bound did not change the happy path (#3387).
#[tokio::test]
async fn a_vision_read_that_finishes_in_time_still_maps_through() {
    let image = PathBuf::from("/tmp/page_0001.png");
    let done = async { Ok::<_, ToolError>(ToolResult::success("the page says hello".to_string())) };
    let read = read_rendered_bounded(done, image, 1, Duration::from_secs(5)).await;
    assert_eq!(read, VisionRead::Read("the page says hello".to_string()));
}

use super::prelude::*;
use crate::testing::{
    self as ops, GreyPixelDiffRequest, SceneTestPlan, SceneTestPlanTestPlanEntry, SceneTestResult,
    TestingScreenshotComparisonMethodRequest,
};
use proto::{
    take_and_compare_screenshot_request::ComparisonMethod,
    take_and_compare_screenshot_response::{
        ComparisonMethodGreyPixelDiffResult, ComparisonMethodResult,
    },
};

pub const METHODS: &[&str] = &[
    "LogTestResult",
    "Plan",
    "SetCameraTransform",
    "TakeAndCompareScreenshot",
];
// none of them waits: the screenshot blocks until it has its answer
pub const SYNC: &[&str] = &[
    "LogTestResult",
    "Plan",
    "SetCameraTransform",
    "TakeAndCompareScreenshot",
];

pub async fn call(state: Rc<RefCell<impl State>>, method: &str, request: &[u8]) -> Reply {
    // a scene not run as a test gets functions that do nothing: every answer is the response's
    // defaults, which encode as no bytes
    if !ops::op_testing_enabled(&mut *state.borrow_mut()) {
        return Ok(Vec::new());
    }
    match method {
        "LogTestResult" => {
            let result = decode::<proto::TestResult>(request)?;
            let result = SceneTestResult {
                name: result.name,
                ok: result.ok,
                error: result.error,
                stack: result.stack,
                total_frames: result.total_frames as i32,
                total_time: result.total_time,
            };
            ops::op_log_test_result(&mut *state.borrow_mut(), result).map_err(text)?;
            Ok(proto::TestResultResponse {}.encode_to_vec())
        }
        "Plan" => {
            let plan = decode::<proto::TestPlan>(request)?;
            let plan = SceneTestPlan {
                tests: plan
                    .tests
                    .into_iter()
                    .map(|test| SceneTestPlanTestPlanEntry { name: test.name })
                    .collect(),
            };
            ops::op_log_test_plan(&mut *state.borrow_mut(), plan).map_err(text)?;
            Ok(proto::TestPlanResponse {}.encode_to_vec())
        }
        "SetCameraTransform" => Ok(proto::SetCameraTransformTestCommandResponse {}.encode_to_vec()),
        "TakeAndCompareScreenshot" => {
            let request = decode::<proto::TakeAndCompareScreenshotRequest>(request)?;
            let grey_pixel_diff = request
                .comparison_method
                .map(|ComparisonMethod::GreyPixelDiff(_)| GreyPixelDiffRequest);
            crate::op_log(
                state.clone(),
                format!(
                    "LOG Object {{methods: Object {{grey_pixel_diff: {}}}}}",
                    match grey_pixel_diff {
                        Some(_) => "Object {}",
                        None => "undefined",
                    }
                ),
            );
            let (Some(position), Some(target), Some(size)) = (
                request.camera_position,
                request.camera_target,
                request.screenshot_size,
            ) else {
                return Err(
                    "takeAndCompareScreenshot: cameraPosition, cameraTarget and screenshotSize are required"
                        .to_owned(),
                );
            };
            let result = ops::op_take_and_compare_snapshot(
                &mut *state.borrow_mut(),
                request.src_stored_snapshot,
                (position.x, position.y, position.z),
                (target.x, target.y, target.z),
                (size.x as u32, size.y as u32),
                TestingScreenshotComparisonMethodRequest { grey_pixel_diff },
            )
            .map_err(text)?;
            Ok(proto::TakeAndCompareScreenshotResponse {
                stored_snapshot_found: result.stored_snapshot_found,
                comparison_method_result: result.grey_pixel_diff.map(|diff| {
                    ComparisonMethodResult::GreyPixelDiff(ComparisonMethodGreyPixelDiffResult {
                        similarity: diff.similarity as f32,
                    })
                }),
            }
            .encode_to_vec())
        }
        _ => unreachable!("a method in METHODS and not here"),
    }
}

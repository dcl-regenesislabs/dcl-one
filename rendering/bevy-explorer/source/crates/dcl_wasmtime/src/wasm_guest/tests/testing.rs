use super::restricted_actions::{compare_calls_with_v8, ticks_for, SCHEDULE};
use super::*;

// A scene that is not run as a test, as every scene here is: its testing functions do nothing.
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn testing() {
    let script = r#"
        const testing = require('~system/Testing');
        schedule([
            ['logTestResult', () =>
                testing.logTestResult({ name: 'a test', ok: false, error: 'wrong', totalFrames: 3, totalTime: 0.5 })],
            ['plan', () => testing.plan({ tests: [{ name: 'a test' }, { name: 'another' }] })],
            ['setCameraTransform', () =>
                testing.setCameraTransform({ position: { x: 1, y: 2, z: 3 }, rotation: { x: 0, y: 0, z: 0, w: 1 } })],
            // V8's module answers `{}`, the method `{ storedSnapshotFound: false }` as the SDK's
            // typings have it: an absent field reads as false
            ['takeAndCompareScreenshot', async () => {
                const { storedSnapshotFound, ...rest } = await testing.takeAndCompareScreenshot({
                    srcStoredSnapshot: 'shot.png',
                    cameraPosition: { x: 1, y: 2, z: 3 },
                    cameraTarget: { x: 8, y: 0, z: 8 },
                    screenshotSize: { x: 64, y: 64 },
                    greyPixelDiff: {},
                });
                return { storedSnapshotFound: storedSnapshotFound ?? false, ...rest };
            }],
        ]);
    "#;
    compare_calls_with_v8(
        &[REPORT, SCHEDULE, script].concat(),
        Engine::default,
        ticks_for(4),
    );
}

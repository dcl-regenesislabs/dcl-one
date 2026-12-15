import json
import importlib.util
import posixpath
import re
import subprocess
import sys
import tempfile
import unittest
import warnings
from pathlib import Path
from unittest.mock import patch

SCRIPT = Path(__file__).parents[1] / 'ui_standards.py'
SPEC = importlib.util.spec_from_file_location('ui_standards', SCRIPT)
ui_standards = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(ui_standards)


class UiStandardsTest(unittest.TestCase):
    def test_scope_includes_web_and_excludes_non_web(self):
        self.assertTrue(ui_standards.is_ui_source('apps/sites/src/Button.jsx'))
        self.assertTrue(ui_standards.is_ui_source('apps/future-web/src/Button.mjs'))
        self.assertTrue(ui_standards.is_ui_source('library/ui/components/Button.tsx'))
        self.assertTrue(ui_standards.is_ui_source('rendering/bevy-explorer/source/react-web/src/Button.tsx'))
        self.assertTrue(ui_standards.is_ui_source('apps/dcl-scene-cli/src/start/deploy_page.js'))
        self.assertFalse(ui_standards.is_ui_source('apps/dcl-scene-cli/scripts/golden-runtime.mjs'))
        self.assertFalse(ui_standards.is_ui_source('apps/dcl-scene-cli/src/templates/main.ts'))
        self.assertFalse(ui_standards.is_ui_source('apps/dcl-scene-cli/testdata/golden/ui/src/index.tsx'))
        self.assertFalse(ui_standards.is_ui_source('rendering/bevy-explorer/source/src/file.ts'))
        self.assertFalse(ui_standards.is_ui_source('services/catalyst/src/main.rs'))

    def test_deep_shared_imports(self):
        found = ui_standards.deep_shared_imports(
            'import { Button } from "@dcl/one-ui"\n'
            'import { useChromeAuth } from "@dcl/one-ui/components/AppChrome/chrome-auth"\n'
            "import type { IconProps } from '@dcl/one-ui/foundations/icons'\n"
            'export { theme } from "@dcl/one-ui/foundations"\n'
            'const page = await import("@dcl/one-ui/components/NavBar/NavBar")\n'
            'vi.mock("@dcl/one-ui/components/AppChrome/chrome-nav", () => ({}))\n'
            'import { EventsPage } from "@dcl/one-ui/apps/sites/events/EventsPage"\n'
            'import logo from "@dcl/one-ui/apps/sites/assets/dcl-logo.svg?url"\n'
            'import { shopFlags } from "@dcl/one-ui/apps/shopping/flags"\n')
        self.assertEqual(found, ['@dcl/one-ui/components/AppChrome/chrome-auth', '@dcl/one-ui/foundations/icons',
                                 '@dcl/one-ui/foundations', '@dcl/one-ui/components/NavBar/NavBar',
                                 '@dcl/one-ui/components/AppChrome/chrome-nav',
                                 '@dcl/one-ui/apps/sites/events/EventsPage',
                                 '@dcl/one-ui/apps/sites/assets/dcl-logo.svg?url',
                                 '@dcl/one-ui/apps/shopping/flags'])

    def test_deep_shared_imports_allow_stylesheets_shop_and_hud_ui_and_comments(self):
        self.assertEqual(ui_standards.deep_shared_imports(
            'import "@dcl/one-ui/foundations.css"\n'
            'import "@dcl/one-ui/foundations/colors/colors.css"\n'
            'import styles from "@dcl/one-ui/text-styles.module.css"\n'
            'import { shopSession } from "@dcl/one-ui/apps/shop/session"\n'
            'import { ARM_MS } from "@dcl/one-ui/apps/hud/design"\n'
            '// import { NavBar } from "@dcl/one-ui/components/NavBar/NavBar"\n'
            'const ALIAS = "@dcl/one-ui/"\n'
            'const other = "@dcl/one-ui-extra/components/X"\n'), [])

    def test_shared_import_scope(self):
        deep = 'import { NavBar } from "@dcl/one-ui/components/NavBar/NavBar"\n'
        sources = {
            'apps/sites/src/Page.tsx': deep,
            'apps/sites/scripts/check.mts': deep,
            'tooling/shop-parity/page.mts': deep,
            'library/shop/cart.ts': deep,
            'library/ui/test/consumer/types.ts': deep,
            'rendering/bevy-explorer/source/react-web/src/App.tsx': deep,
            'apps/sites/README.md': deep,
            'apps/sites/src/Clean.tsx': 'import { NavBar } from "@dcl/one-ui"\n',
            'apps/sites/src/features/shop/discovery/components/LivePromo.tsx':
                f'const A = lazy(() => import("{ui_standards.LAZY_ANIMATED_BACKGROUND}"))\n',
            'apps/sites/src/features/shop/discovery/components/LivePromo.test.tsx': deep,
            'apps/sites/src/Other.tsx': f'const A = lazy(() => import("{ui_standards.LAZY_ANIMATED_BACKGROUND}"))\n',
        }
        issues = ui_standards.shared_import_issues(sources, sources.__getitem__)
        self.assertEqual([issue.split(':')[0] for issue in issues],
                         ['apps/sites/scripts/check.mts', 'apps/sites/src/Other.tsx', 'apps/sites/src/Page.tsx',
                          'apps/sites/src/features/shop/discovery/components/LivePromo.test.tsx',
                          'library/shop/cart.ts', 'tooling/shop-parity/page.mts'])
        self.assertIn("from '@dcl/one-ui' instead", issues[0])

    def test_only_shop_preview_adapters_import_its_public_entry(self):
        web = 'apps/sites/src/features/shop/detail/components/AvatarStage.tsx'
        names = 'apps/sites/src/features/shop/names/NamesLiveAvatar.tsx'
        hud = 'apps/bevy-explorer/src/play/host.ts'
        entry = 'import { AvatarStage } from "@dcl/one-ui/apps/shop/preview"'
        private = 'import { AvatarStage } from "@dcl/one-ui/apps/shop/preview/AvatarStage"'
        for adapter in (web, names):
            with self.subTest(adapter=adapter):
                self.assertEqual(ui_standards.shared_import_issues([adapter], {adapter: entry}.__getitem__), [])
        stylesheet = 'import "@dcl/one-ui/apps/shop/preview/PreviewFrame.module.css"'
        for path, text in ((web, private), (names, private), (hud, private), (web, stylesheet), (hud, stylesheet)):
            with self.subTest(path=path, text=text):
                issues = ui_standards.shared_import_issues([path], {path: text}.__getitem__)
                self.assertEqual(len(issues), 1)
                self.assertIn('is private to the Shop web preview', issues[0])
        issues = ui_standards.shared_import_issues([hud], {hud: entry}.__getitem__)
        self.assertEqual(len(issues), 1)
        self.assertIn('restricted to the listed Shop web preview adapters', issues[0])

    def test_inspector_tooltip_import_is_limited_to_its_adapter_and_component(self):
        adapter = 'apps/creator-hub/packages/inspector/src/components/ui/Tooltip.ts'
        shop = 'apps/sites/src/features/shop/detail/ItemDetail.tsx'
        tooltip = 'export { Tooltip } from "@dcl/one-ui/components/Tooltip/Tooltip"'
        button = 'export { Button } from "@dcl/one-ui/components/Button/Button"'
        sources = {adapter: tooltip, shop: tooltip}
        self.assertEqual([issue.split(':')[0] for issue in ui_standards.shared_import_issues(
            sources, sources.__getitem__)], [shop])
        self.assertTrue(ui_standards.shared_import_issues([adapter], {adapter: button}.__getitem__))

    def test_relative_shared_imports(self):
        found = ui_standards.relative_shared_imports('apps/sites/scripts/check.mts', (
            'import { SECTIONS } from "../../../library/ui/apps/sites/flow-map/exflowmapdata"\n'
            "import type { IconProps } from '../../../library/ui/foundations/icons/index.ts'\n"
            'export { Button } from "../../../library/ui/components/Button/Button"\n'
            'import "../../../library/ui/foundations/setup"\n'
            'let copy: typeof import("../../../library/ui/apps/sites/status/statusCopy.ts")\n'
            'const page = await import("../../../library/ui/components/NavBar/NavBar")\n'
            'const legacy = require("../../../library/ui/index.ts")\n'
            'vi.mock("../../../library/ui/components/AppChrome/chrome-nav", () => ({}))\n'
            'vi.doMock("../../../library/ui/svg/logo.svg?url")\n'
            'import { x } from "../../../library/ui"\n'))
        self.assertEqual(found, ['../../../library/ui/apps/sites/flow-map/exflowmapdata',
                                 '../../../library/ui/foundations/icons/index.ts',
                                 '../../../library/ui/components/Button/Button',
                                 '../../../library/ui/foundations/setup',
                                 '../../../library/ui/apps/sites/status/statusCopy.ts',
                                 '../../../library/ui/components/NavBar/NavBar',
                                 '../../../library/ui/index.ts',
                                 '../../../library/ui/components/AppChrome/chrome-nav',
                                 '../../../library/ui/svg/logo.svg?url',
                                 '../../../library/ui'])

    def test_relative_shared_imports_allow_stylesheets_tooling_fixtures_and_other_paths(self):
        self.assertEqual(ui_standards.relative_shared_imports('apps/sites/src/web/pages/Example.browser.test.ts', (
            'import styles from "../../../../../library/ui/components/Button/Button.module.css"\n'
            'import css from "../../../../../library/ui/components/Button/Button.module.css?inline"\n'
            'import { openSession } from "../../../../../library/ui/figma/review/scripts/capture-browser.mjs"\n'
            '// import { NavBar } from "../../../../../library/ui/components/NavBar/NavBar"\n'
            "const fixture = 'import { x } from \"../../../../../library/ui/apps/shop/capabilities.ts\"'\n"
            'const root = new URL("../../../../../library/ui/", import.meta.url)\n'
            'import { flow } from "../../../../../library/web-core/flow-map"\n'
            'import { ui } from "../../../../../library/uikit/index"\n'
            'import { Page } from "./Page"\n'
            'import { NavBar } from "@dcl/one-ui"\n')), [])

    def test_relative_shared_imports_allow_only_the_listed_build_helper(self):
        config = 'apps/creator-hub/packages/creator-hub/renderer/vite.config.js'
        self.assertEqual(ui_standards.relative_shared_imports(config, (
            "import { dropUnusedSharedAssets } from '../../../../../library/ui/vite-assets.ts'\n")), [])
        self.assertEqual(ui_standards.relative_shared_imports(config, (
            "import { helper } from '../../../../../library/ui/vite-helpers.ts'\n")),
            ['../../../../../library/ui/vite-helpers.ts'])

    def test_relative_shared_imports_allow_only_the_capture_runner_and_its_data(self):
        driver = 'apps/sites/src/captures/run.ts'
        self.assertEqual(ui_standards.relative_shared_imports(driver, (
            'import { capture } from "../../../../library/ui/captures/runner.ts"\n'
            'import { parseCaptureArgs } from "../../../../library/ui/captures/options.ts"\n'
            'import type { CaptureFlowInfo } from "../../../../library/ui/captures/flow.ts"\n')), [])
        self.assertEqual(ui_standards.relative_shared_imports(driver, (
            'import { uiTarget } from "../../../../library/ui/captures/capture.ts"\n'
            'import { capture } from "../../../../library/ui/captures/runner"\n'
            'import { VIEWS } from "../../../../library/ui/captures/views.tsx"\n')),
            ['../../../../library/ui/captures/capture.ts', '../../../../library/ui/captures/runner',
             '../../../../library/ui/captures/views.tsx'])

    def test_relative_shared_imports_allow_the_capture_runner_only_in_the_sites_capture_tooling(self):
        runner = 'import { capture } from "../../../../library/ui/captures/runner.ts"\n'
        self.assertEqual(ui_standards.relative_shared_imports('apps/sites/src/captures/run.ts', runner), [])
        # The same specifier, from the same depth, in the app itself or in a folder whose name starts alike.
        for production in ('apps/sites/src/web/Example.tsx', 'apps/sites/src/captures-old/run.ts'):
            self.assertEqual(ui_standards.relative_shared_imports(production, runner),
                             ['../../../../library/ui/captures/runner.ts'], production)
        self.assertEqual(ui_standards.relative_shared_imports('apps/creator-hub/src/app/flows.ts', (
            'import type { CaptureFlowInfo } from "../../../../library/ui/captures/flow.ts"\n')),
            ['../../../../library/ui/captures/flow.ts'])

    def test_relative_shared_imports_resolve_against_the_file(self):
        specifier = 'import { x } from "../../library/ui/index.ts"\n'
        self.assertEqual(ui_standards.relative_shared_imports('apps/sites/check.mts', specifier),
                         ['../../library/ui/index.ts'])
        self.assertEqual(ui_standards.relative_shared_imports('apps/sites/scripts/check.mts', specifier), [])

    def test_relative_shared_import_scope(self):
        relative = 'import { SECTIONS } from "../../../library/ui/apps/sites/flow-map/data"\n'
        pending = 'apps/sites/src/routes/routes/_index.tsx'
        sources = {
            'apps/sites/scripts/check.mts': relative,
            pending: 'import { x } from "' + '../' * pending.count('/') + 'library/ui/components/X"\n',
            'apps/sites/README.md': relative,
            'library/shop/scripts/x/check.mts': relative,
            'tooling/shop-parity/page.mts': relative,
            'apps/sites/scripts/clean.mts': 'import { SECTIONS } from "@web-core/flow-map"\n',
        }
        issues = ui_standards.shared_import_issues(sources, sources.__getitem__)
        self.assertEqual(sorted(issue.split(':')[0] for issue in issues),
                         sorted(['apps/sites/scripts/check.mts', pending]))
        self.assertIn("from '@dcl/one-ui' instead", issues[0])

    def test_shared_import_scope_empty(self):
        self.assertEqual(ui_standards.shared_import_issues(set(), lambda name: ''), [])

    def test_forbidden_imports(self):
        self.assertTrue(ui_standards.forbidden_imports("import styled from 'styled-components'"))
        self.assertTrue(ui_standards.forbidden_imports("import { styled } from '@mui/material'"))
        self.assertTrue(ui_standards.forbidden_imports("import {\n Box, styled,\n} from '@mui/material'"))
        self.assertTrue(ui_standards.forbidden_imports("import { css } from '@emotion/css'"))
        self.assertTrue(ui_standards.forbidden_imports("++i; import styled from 'styled-components'"))
        self.assertTrue(ui_standards.forbidden_imports("const styled = require('styled-components')"))
        self.assertFalse(ui_standards.forbidden_imports(
            "// import styled from 'styled-components'\nconst x = \"import styled from 'styled-components'\""))
        self.assertFalse(ui_standards.forbidden_imports("import styles from './Button.module.css'"))

    def test_forbidden_import_forms(self):
        for source in ("import styled from '@mui/material/styles/styled'",
                       "import styled from '@mui/system/styled'",
                       "import createStyled from '@emotion/styled/base'",
                       "const lazy = import('styled-components')",
                       "require('styled-components')",
                       "import 'styled-components'",
                       "export { default } from 'styled-components'",
                       "import styled from '@mui/styled-engine'",
                       "const { styled } = require('@mui/material')",
                       "import * as M from '@mui/material'\nconst Card = M.styled('div')({})"):
            with self.subTest(source=source):
                self.assertTrue(ui_standards.forbidden_imports(source))

    def test_strings_and_comments_are_not_imports(self):
        self.assertTrue(ui_standards.forbidden_imports(
            "const icons = import.meta.glob('./icons/*.svg')\nimport styled from 'styled-components'\n/** doc */"))
        self.assertFalse(ui_standards.forbidden_imports(
            "import x from './a'\nconst s = \"y from 'styled-components'\""))
        self.assertFalse(ui_standards.forbidden_imports("export function styled() { return '@mui/system' }"))
        self.assertFalse(ui_standards.forbidden_imports("const url = 'https://example.invalid/styled-components'"))

    def test_statements_without_semicolons_stay_separate(self):
        self.assertFalse(ui_standards.forbidden_imports(
            "import { styled } from './theme'\nimport { Box } from '@mui/material'"))
        self.assertFalse(ui_standards.forbidden_imports(
            "export const styled = 1\nimport { Box } from '@mui/material'"))
        self.assertFalse(ui_standards.forbidden_imports(
            "export { styled } from './theme'\nconst m = import('@mui/material')"))
        self.assertTrue(ui_standards.forbidden_imports(
            "import {\n  Box,\n  styled\n} from '@mui/material'\nconst a = 1"))
        self.assertTrue(ui_standards.forbidden_imports("const { styled } = await import('@mui/material')"))

    def test_namespace_styled_is_counted_once(self):
        source = "import * as M from '@mui/material'\nconst A = M.styled('a')({})\nconst B = M.styled('b')({})"
        self.assertEqual(ui_standards.forbidden_imports(source), ['M.styled'])

    def test_emotion_jsx_pragma_is_detected(self):
        self.assertTrue(ui_standards.forbidden_imports("/** @jsxImportSource @emotion/react */\nexport const A = 1"))
        self.assertTrue(ui_standards.mentions_css_in_js("/** @jsxImportSource @emotion/react */"))

    def test_mentions_css_in_js(self):
        self.assertTrue(ui_standards.mentions_css_in_js('  styled,'))
        self.assertTrue(ui_standards.mentions_css_in_js("} from 'styled-components'"))
        self.assertTrue(ui_standards.mentions_css_in_js("} from '@mui/material'"))
        self.assertFalse(ui_standards.mentions_css_in_js('  Box,'))

    def test_component_stylesheets(self):
        self.assertTrue(ui_standards.is_component_stylesheet('apps/sites/src/Button.css', {'apps/sites/src/Button.tsx'}))
        self.assertTrue(ui_standards.is_component_stylesheet('apps/sites/src/botón.css', {'apps/sites/src/Botón.tsx'}))
        self.assertTrue(ui_standards.is_component_stylesheet('apps/sites/src/Old.css', {'apps/sites/src/Old.jsx'}))
        self.assertFalse(ui_standards.is_component_stylesheet('apps/sites/src/Button.module.css', {'apps/sites/src/Button.tsx'}))
        self.assertFalse(ui_standards.is_component_stylesheet('apps/sites/src/global.css', {'apps/sites/src/Button.tsx'}))
        self.assertFalse(ui_standards.is_component_stylesheet('apps/sites/src/App.css', {'apps/sites/src/App.tsx'}))
        self.assertFalse(ui_standards.is_component_stylesheet('apps/sites/src/main.css', {'apps/sites/src/main.tsx'}))
        self.assertFalse(ui_standards.is_component_stylesheet(
            'rendering/bevy-explorer/source/react-web/src/App.css', {'rendering/bevy-explorer/source/react-web/src/App.tsx'}))
        self.assertTrue(ui_standards.is_component_stylesheet(
            'apps/sites/src/components/Main/Main.css', {'apps/sites/src/components/Main/Main.tsx'}))
        self.assertTrue(ui_standards.is_component_stylesheet(
            'apps/sites/src/Button/index.css', {'apps/sites/src/Button/index.tsx'}))

    def test_added_lines_keep_lines_starting_with_plus(self):
        diff = '--- a/x.ts\n+++ b/x.ts\n@@ -0,0 +1,2 @@\n+++i\n+const a = 1\n'
        self.assertEqual(ui_standards.added_lines(diff), ['++i', 'const a = 1'])


class TokensReportTest(unittest.TestCase):
    LENGTHS = ui_standards.token_lengths(
        '--dcl-space-8: 8px; --dcl-space-16: 16px; --dcl-radius-md: 12px; --dcl-font-size-body-md: 16px;')

    def test_token_lengths_read_the_space_and_radius_tokens_only(self):
        self.assertEqual(self.LENGTHS, {8.0, 12.0, 16.0})

    def test_stylesheet_report_counts_literals_token_uses_and_drift(self):
        css = ('/* no token for the hero: reference #0b0a0c */\n'
               '.hero { background: #0b0a0c url("red.svg"); color: rgba(255, 255, 255, 0.6); border-color: white;\n'
               '  padding: 16px 10px; border-radius: 12px; font-family: Inter, sans-serif; }\n'
               '.card { color: var(--dcl-text-primary); gap: var(--dcl-space-8); outline: 1px solid transparent;\n'
               '  white-space: nowrap; margin: 8px; content: "white"; }\n'
               '@media (min-width: 768px) { .hero { padding: 0 16px; } }\n')
        self.assertEqual(ui_standards.stylesheet_report(css, self.LENGTHS),
                         {'colours': 3, 'lengths': 4, 'fonts': 1, 'tokens': 2, 'drift': 1})

    def test_tokens_report_lists_each_stylesheet_and_the_totals(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'a').mkdir()
            (root / 'node_modules').mkdir()
            (root / 'a' / 'A.module.css').write_text('.a { color: #fff; }')
            (root / 'b.css').write_text('.b { gap: 8px; color: var(--dcl-text-primary); }')
            (root / 'node_modules' / 'x.css').write_text('.x { color: red; }')
            lines = ui_standards.tokens_report([str(root)], self.LENGTHS)
            self.assertEqual(len(lines), 4)
            self.assertIn('a/A.module.css', lines[1])
            self.assertTrue(lines[3].startswith('total (2 files)'))
            self.assertEqual(lines[3].split()[-5:], ['1', '1', '0', '1', '0'])
            result = subprocess.run([sys.executable, str(SCRIPT), '--tokens', str(root)], capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout.splitlines()[-1].split()[-5:], ['1', '1', '0', '1', '0'])

    def test_token_floor_counts_tokens_and_primitives_outside_comments(self):
        primitives = ui_standards.primitive_names(':root { --ink-1: #fff; --panel: #000; /* --gone: 1px; */ }')
        self.assertEqual(primitives, {'--ink-1', '--panel'})
        text = '.a { color: var(--dcl-text-default); background: var(--panel); border-color: var(--own); }\n/* var(--ink-1) */'
        self.assertEqual(ui_standards.floor_counts(text, primitives), {'tokens': 1, 'primitives': 1})

    def test_token_floor_fails_on_fewer_tokens_or_more_primitives(self):
        floor = {'a.css': {'tokens': 3, 'primitives': 1}}
        self.assertEqual(ui_standards.floor_issues(floor, {'a.css': {'tokens': 4, 'primitives': 0}}), [])
        self.assertEqual(len(ui_standards.floor_issues(floor, {'a.css': {'tokens': 2, 'primitives': 2}})), 2)
        self.assertEqual(ui_standards.floor_issues({}, {'new.css': {'tokens': 0, 'primitives': 1}}),
                         ['new.css: 1 uses of primitives.css properties, the ceiling is 0'])

    def test_token_floor_fails_on_an_entry_whose_stylesheet_is_gone(self):
        floor = {'moved.css': {'tokens': 3, 'primitives': 0}, 'kept.css': {'tokens': 1, 'primitives': 0}}
        current = {'kept.css': {'tokens': 1, 'primitives': 0}, 'new.css': {'tokens': 0, 'primitives': 0}}
        self.assertEqual(ui_standards.floor_issues(floor, current),
                         ['moved.css: the floor records a stylesheet that is not there; run --write-token-floor'])

    def test_recorded_floor_leaves_out_a_stylesheet_with_no_use(self):
        current = {'a.css': {'tokens': 2, 'primitives': 0}, 'b.css': {'tokens': 0, 'primitives': 1},
                   'none.css': {'tokens': 0, 'primitives': 0}}
        recorded = ui_standards.recorded_floor(current)
        self.assertEqual(sorted(recorded), ['a.css', 'b.css'])
        self.assertEqual(ui_standards.floor_issues(recorded, current), [])

    def test_kit_ceiling_counts_components_and_skips_tests_stories_and_other_files(self):
        files = ['kit/Button.tsx', 'kit/menu/Menu.jsx', 'kit/Button.test.tsx', 'kit/Button.spec.tsx',
                 'kit/Button.stories.tsx', 'kit/Button.browser.test.tsx', 'kit/index.ts', 'kit/Button.module.css',
                 'kitchen/Sink.tsx', 'other/Other.tsx']
        self.assertEqual(ui_standards.kit_counts(files, ('kit', 'gone')), {'kit': 2, 'gone': 0})

    def test_ceiling_file_must_map_paths_to_whole_numbers(self):
        self.assertEqual(ui_standards.read_ceiling('{"kit": 2}'), {'kit': 2})
        for text in ('[1]', '"kit"', '{"kit": "2"}', '{"kit": 1.5}', '{"kit": true}', '{"kit": -1}', '{"kit": null}',
                     '{'):
            with self.assertRaises(ValueError, msg=text):
                ui_standards.read_ceiling(text)

    def test_raised_ceilings_names_each_value_above_its_limit_and_lets_a_new_kit_pass(self):
        self.assertEqual(ui_standards.raised_ceilings({'kit': 3, 'other': 2}, {'kit': 3, 'other': 1, 'new': 5}), [])
        self.assertEqual(ui_standards.raised_ceilings({'kit': 3}, {'kit': 4}),
                         ['kit: 4 is above the recorded ceiling of 3; a ceiling is never raised'])

    def test_kit_ceiling_fails_when_a_kit_grows_and_passes_when_one_is_below_its_ceiling(self):
        ceiling = {'kit': 3, 'other': 1}
        self.assertEqual(ui_standards.kit_issues(ceiling, {'kit': 3, 'other': 1}), [])
        self.assertEqual(ui_standards.kit_issues(ceiling, {'kit': 4, 'other': 0}), [
            'kit: 4 component files, the ceiling is 3; add shared components to library/ui/components instead'])

    def test_kit_ceiling_fails_on_an_unrecorded_kit_and_on_an_entry_that_names_no_kit(self):
        self.assertEqual(ui_standards.kit_issues({}, {'new': 1}), [
            'new: 1 component files, the ceiling is 0; add shared components to library/ui/components instead'])
        self.assertEqual(ui_standards.kit_issues({}, {'empty': 0}), [])
        self.assertEqual(ui_standards.kit_issues({'removed': 2}, {}), [
            'removed: the ceiling records a kit that is not in KIT_PATHS; run --write-kit-ceiling'])

    def test_control_count_counts_raw_elements_and_widget_roles_outside_comments(self):
        source = ('// <button> in a comment\n'
                  '/* <input /> and role="dialog" */\n'
                  'const a = i < input.length\n'
                  'const b = <button type="button" />\n'
                  'const c = <input\n  value="x" />\n'
                  'const d = <select>{options}</select>\n'
                  'const e = <textarea/>\n'
                  'const f = <div role="dialog" />\n'
                  "const g = <div role={'tab'} />\n"
                  'const h = <div role="status" />\n'
                  'const i = <div data-role="tab" />\n'
                  'const j = <Button /> <buttonish /> <div role="tabs" />\n'
                  'const k = <div role="button" tabIndex={0} onClick={buy}>Buy</div>\n'
                  'const l = <div contentEditable role="textbox" />\n')
        self.assertEqual(ui_standards.control_count(source), 8)

    def test_the_script_compiles_with_warnings_as_errors(self):
        # An invalid escape in a string, such as a `\/` in the docstring, warns on every run from Python 3.12 and is a
        # SyntaxError under -W error. The source is compiled here directly, never through an import cache.
        with warnings.catch_warnings():
            warnings.simplefilter('error')
            compile(SCRIPT.read_text(encoding='utf-8'), str(SCRIPT), 'exec')

    def test_control_count_keeps_regex_literals_and_jsx_text_that_look_like_comments(self):
        # A `//` in a regex literal or a URL in JSX text opens no comment, so the control after it on the line counts.
        self.assertEqual(ui_standards.control_count('const ok = /^https:\\/\\//.test(u); const b = <button />\n'), 1)
        self.assertEqual(ui_standards.control_count('const a = <p>See https://decentraland.org</p><button />\n'), 1)
        # A `/*` in a regex literal opens no comment, so every line after it still counts.
        self.assertEqual(ui_standards.control_count('const t = s.replace(/\\/*$/, "")\nconst b = <button />\n'
                                                    'const c = <div role="tab" />\n'), 2)
        # An apostrophe in JSX text is no string, so a real comment after it is still blanked.
        self.assertEqual(ui_standards.control_count("const a = <p>Don't</p>{/* <button /> */}<p>It's</p>\n"), 0)

    def test_control_count_blanks_genuine_comments_and_keeps_quoted_literals(self):
        comments = ('// <button /> on its own line\n'
                    'const a = buy(); // <input /> after code\n'
                    'const b = <div>{/* <select /> in JSX */}</div>\n'
                    'const c = (/* <textarea /> */ 1)\n'
                    '/*\n  <div role="dialog" />\n*/\n')
        self.assertEqual(ui_standards.control_count(comments), 0)
        # A quoted `//` or `/*` opens no comment: the code after it still counts, and a quoted role is a role.
        literals = ("const u = 'https://example.org'; const b = <button />\n"
                    'const o = "/*"\nconst c = <input />\n'
                    'const t = `a // b`; const d = <div role="switch" />\n'
                    "const e = <div role={'listbox'} />\n")
        self.assertEqual(ui_standards.control_count(literals), 4)

    def test_control_count_roles_are_the_ones_the_standard_lists(self):
        # docs/ui-standards.md names the widget roles the count reads; the two lists change together.
        counted = set(re.search(r'\(\?:([a-z|]+)\)\\1', ui_standards.WIDGET_ROLE.pattern).group(1).split('|'))
        doc = (ui_standards.ROOT / 'docs' / 'ui-standards.md').read_text(encoding='utf-8')
        bullet = next(line for line in doc.splitlines() if '--control-ceiling`, the same check' in line)
        listed = set(re.findall(r'`([a-z]+)`', re.search(r'hand-built widget role \(([^)]*)\)', bullet).group(1)))
        self.assertEqual(listed, counted)

    def test_control_path_skips_tests_fixtures_stories_and_other_files(self):
        root = ui_standards.CONTROL_PATHS[0]
        self.assertEqual(ui_standards.control_path(f'{root}/market/Account.tsx'), root)
        self.assertEqual(ui_standards.control_path(f'{root}/Menu.jsx'), root)
        for name in (f'{root}/market/Account.test.tsx', f'{root}/market/account.browser.tsx',
                     f'{root}/market/Account.stories.tsx', f'{root}/market/Account.spec.jsx',
                     f'{root}/market/account.ts', f'{root}ping/Cart.tsx', 'apps/sites/src/Home.tsx'):
            self.assertIsNone(ui_standards.control_path(name), name)

    def test_control_totals_sum_each_path_and_name_the_files_that_gained(self):
        self.assertEqual(ui_standards.control_totals({'p/a/A.tsx': 2, 'p/B.tsx': 1}, ('p', 'q')), {'p': 3, 'q': 0})
        before = {'p/A.tsx': 2, 'p/B.tsx': 1}
        current = {'p/A.tsx': 3, 'p/B.tsx': 0, 'p/C.tsx': 1}
        self.assertEqual(ui_standards.gained_controls('p', before, current, ('p',)),
                         ' (p/A.tsx: 3, the base revision 2; p/C.tsx: 1, the base revision 0)')
        self.assertEqual(ui_standards.gained_controls('p', before, before, ('p',)), '')

    def test_control_ceiling_fails_above_the_ceiling_and_on_an_entry_that_names_no_path(self):
        self.assertEqual(ui_standards.control_issues({'p': 2}, {'p': 2}, {}, {}, ('p',)), [])
        self.assertEqual(ui_standards.control_issues({'p': 2}, {'p': 1}, {}, {}, ('p',)), [])
        self.assertEqual(ui_standards.control_issues({'p': 2}, {'p': 3}, {'p/A.tsx': 2}, {'p/A.tsx': 3}, ('p',)), [
            'p: 3 raw controls, the ceiling is 2; build them from the @dcl/one-ui components instead'
            ' (p/A.tsx: 3, the base revision 2)'])
        self.assertEqual(ui_standards.control_issues({'p': 0, 'gone': 1}, {'p': 0}, {}, {}, ('p',)), [
            'gone: the ceiling records a path that is not in CONTROL_PATHS; run --write-control-ceiling'])


class UiStandardsIntegrationTest(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.root = Path(self.directory.name)
        self.git('init', '-q')
        self.commit('initial')
        self.patch = patch.object(ui_standards, 'ROOT', self.root)
        self.patch.start()
        self.addCleanup(self.patch.stop)
        self.path = self.root / 'apps/sites/src'
        self.path.mkdir(parents=True)

    def git(self, *args):
        return subprocess.run(['git', *args], cwd=self.root, check=True, capture_output=True,
                              encoding='utf-8').stdout

    def test_shared_control_paint_tracks_both_the_jsx_binding_and_the_module(self):
        source = self.path / 'Home.tsx'
        css = self.path / 'Home.module.css'
        consumer = ("import { JumpInCTA as CTA } from '@dcl/one-ui'\n"
                    "import local from './Home.module.css'\n"
                    "const home = <CTA appearance='hud' className={local.hangOut} />\n")
        css.write_text('.hangOut { width: 240px; margin: auto }\n'
                       '.other:hover { color: red }\n.hangOut:hover svg { fill: red }')
        source.write_text(consumer)
        self.assertEqual(ui_standards.check('HEAD'), [])
        self.git('add', '.')
        self.commit('layout and shared variant')
        paint = ("\n.hangOut::before { border: 4px solid white; content: '' }\n"
                 '@media (hover: hover) and (pointer: fine) {\n'
                 ' .hangOut:hover:not([data-disabled], [data-loading]) { background-color: pink }\n'
                 ' .hangOut:hover:not([data-disabled], [data-loading])::before { opacity: 1 }\n}'
                 '\n.hangOut { &:focus-visible { outline: none } }')
        css.write_text(css.read_text() + paint)
        issues = ui_standards.check('HEAD')
        self.assertEqual(len(issues), 5)
        for prop in ('border', 'content', 'background-color', 'opacity', 'outline'):
            self.assertTrue(any(f'sets {prop} on a shared control' in issue for issue in issues), prop)
        self.assertEqual(ui_standards.check('HEAD', staged=True), [])
        self.git('add', '.')
        self.assertEqual(ui_standards.check('HEAD', staged=True), issues)
        source.write_text(consumer.replace("from '@dcl/one-ui'", "from './local'"))
        self.assertEqual(ui_standards.check('HEAD'), [])
        self.git('add', '.')
        self.commit('local decoration')
        source.write_text(consumer)
        self.assertEqual(ui_standards.check('HEAD'), issues)

    def test_shared_control_paint_ignores_reformatted_and_retokened_existing_declarations(self):
        source = self.path / 'Home.tsx'
        css = self.path / 'Home.module.css'
        source.write_text("import { Button } from '@dcl/one-ui'\n"
                          "import local from './Home.module.css'\n"
                          "const home = <Button className={local.cta} />\n")
        css.write_text('.cta { width: 240px; color: #fff }\n'
                       '.cta:hover:not([data-disabled], [data-loading]) { box-shadow: 0 0 0 1px red }\n')
        self.git('add', '.')
        self.commit('existing paint')
        css.write_text('.cta {\n  width: 320px;\n  margin: 0 auto;\n  color: var(--dcl-text-primary);\n}\n'
                       '.cta:hover:not(\n  [data-disabled],\n  [data-loading]\n) {\n'
                       '  box-shadow:\n    0 0 0 1px\n    red;\n}\n')
        self.assertEqual(ui_standards.check('HEAD'), [])
        css.write_text(css.read_text() + '.cta:hover:not([data-disabled], [data-loading]) { background: red }\n')
        issues = ui_standards.check('HEAD')
        self.assertEqual(len(issues), 1)
        self.assertIn('.cta:hover:not([data-disabled], [data-loading]) sets background', issues[0])

    def test_shared_control_paint_keeps_descendant_combinators_significant(self):
        css = self.path / 'Home.module.css'
        self.bind_cta()
        css.write_text('.cta { width: 240px }\n.cta [data-active] { color: red }\n')
        self.git('add', '.')
        self.commit('descendant paint')
        css.write_text(css.read_text() + '.cta [data-other] { background: red }\n')
        self.assertEqual(ui_standards.check('HEAD'), [])
        css.write_text('.cta { width: 240px }\n.cta[data-active] { color: red }\n')
        issues = ui_standards.check('HEAD')
        self.assertEqual(len(issues), 1, issues)
        self.assertIn('.cta[data-active] sets color', issues[0])

    def test_shared_control_paint_normalizes_quoted_attribute_values_in_the_report(self):
        self.assertEqual(ui_standards.normalize_selector(".cta[data-x='1']"), '.cta[data-x="1"]')
        self.assertEqual(ui_standards.normalize_selector('.cta[data-x="spaced  name"]'), '.cta[data-x="spaced  name"]')
        self.assertEqual(ui_standards.normalize_selector('.cta [data-x]'), '.cta [data-x]')

    def test_shared_control_paint_follows_a_moved_or_renamed_module(self):
        self.bind_cta()
        (self.path / 'Home.module.css').write_text('.cta { color: red }\n.cta:hover { background: blue }\n')
        self.git('add', '.')
        self.commit('existing paint')
        self.git('mv', 'apps/sites/src/Home.module.css', 'apps/sites/src/Page.module.css')
        (self.path / 'Home.tsx').write_text((self.path / 'Home.tsx').read_text().replace('Home.module', 'Page.module'))
        self.assertEqual(ui_standards.check('HEAD'), [])
        (self.root / 'library/ui/apps/sites').mkdir(parents=True)
        self.git('mv', 'apps/sites/src', 'library/ui/apps/sites/home')
        self.assertEqual(ui_standards.check('HEAD'), [])
        self.assertEqual(ui_standards.check('HEAD', staged=True), [])

    def test_shared_control_paint_credits_rewrites_but_not_paint_another_class_still_carries(self):
        css = self.path / 'Home.module.css'
        self.bind_cta()
        css.write_text('.cta { background: #fff; border: 1px solid #fff }\n.cta:hover { color: red }\n'
                       '.legacy { background: #111 }\n')
        (self.path / 'Old.tsx').write_text("import { Button } from '@dcl/one-ui'\n"
                                           "import local from './Home.module.css'\n"
                                           'const old = <Button className={local.legacy} />\n')
        self.git('add', '.')
        self.commit('existing paint')
        css.write_text('.cta { background-color: var(--bg); border-color: var(--line); border-style: solid;\n'
                       '  border-radius: 0; border-width: 2px }\n.cta:hover:not([data-disabled]) { color: red }\n'
                       '.legacy { background: #111 }\n')
        self.assertEqual(ui_standards.check('HEAD'), [])
        (self.path / 'Old.tsx').write_text("import local from './Home.module.css'\n"
                                           'const old = <a className={local.legacy} />\n'
                                           "import { Button } from '@dcl/one-ui'\n"
                                           'const promo = <Button className={local.promo} />\n')
        css.write_text(css.read_text() + '.promo { background: hotpink }\n')
        issues = ui_standards.check('HEAD')
        self.assertEqual(len(issues), 1, issues)
        self.assertIn('.promo sets background', issues[0])

    def bind_cta(self, name='Home.tsx', cls='cta', control="Button } from '@dcl/one-ui'"):
        (self.path / name).write_text(f"import {{ {control}\n"
                                      "import local from './Home.module.css'\n"
                                      f"const home = <Button className={{local.{cls}}} />\n")

    def test_shared_control_paint_follows_a_moved_or_renamed_binding(self):
        css = self.path / 'Home.module.css'
        self.bind_cta()
        css.write_text('.cta { color: red }\n.cta:hover { background: blue }\n')
        self.git('add', '.')
        self.commit('existing paint')
        (self.path / 'Home.tsx').unlink()
        self.bind_cta('Page.tsx')
        self.assertEqual(ui_standards.check('HEAD'), [])
        self.bind_cta('Page.tsx', 'primary')
        css.write_text('.primary { color: red }\n.primary:hover { background: blue }\n')
        self.assertEqual(ui_standards.check('HEAD'), [])
        css.write_text(css.read_text() + '.primary:active { outline: 1px solid green }\n')
        issues = ui_standards.check('HEAD')
        self.assertEqual(len(issues), 1, issues)
        self.assertIn('.primary:active sets outline on a shared control in apps/sites/src/Page.tsx', issues[0])

    def test_shared_control_paint_normalizes_legacy_pseudo_elements_and_attribute_quotes(self):
        css = self.path / 'Home.module.css'
        self.bind_cta()
        css.write_text(".cta:before { color: red }\n.cta[data-x='1'] { color: red }\n")
        self.git('add', '.')
        self.commit('existing paint')
        css.write_text('.cta::before { color: red }\n.cta[data-x="1"] { color: red }\n')
        self.assertEqual(ui_standards.check('HEAD'), [])
        css.write_text(css.read_text() + ".cta:after { content: '' }\n")
        issues = ui_standards.check('HEAD')
        self.assertEqual(len(issues), 1, issues)
        self.assertIn('.cta::after sets content', issues[0])

    def test_shared_control_paint_covers_state_classes_and_every_paint_spelling(self):
        self.bind_cta()
        (self.path / 'Home.module.css').write_text(
            '.cta.active { background: red }\n.cta { BORDER-TOP-COLOR: red; -webkit-box-shadow: none;\n'
            '  border-radius: 0; border-width: 2px }\n')
        issues = ui_standards.check('HEAD')
        self.assertEqual(len(issues), 3, issues)
        for text in ('.cta.active sets background', '.cta sets border-top-color', '.cta sets -webkit-box-shadow'):
            self.assertTrue(any(text in issue for issue in issues), text)

    def test_shared_control_paint_covers_the_tokens_the_controls_paint_from(self):
        self.bind_cta()
        (self.path / 'Home.module.css').write_text(
            '.cta { --dcl-primary-primary: hotpink; --dcl-transparencies-white-10: red; --dcl-action-primary: red;\n'
            '  --download-hover: red; --split-fill: red; --frame-ring: red; --dcl-system-red-dark-2: red;\n'
            '  --unrelated-gap: 4px }\n')
        issues = ui_standards.check('HEAD')
        self.assertEqual(len(issues), 7, issues)
        for prop in ('--dcl-primary-primary', '--dcl-transparencies-white-10', '--dcl-action-primary',
                     '--download-hover', '--split-fill', '--frame-ring', '--dcl-system-red-dark-2'):
            self.assertTrue(any(f'.cta sets {prop}' in issue for issue in issues), prop)

    def test_shared_control_paint_keeps_a_comma_before_nested_parentheses_inside_one_selector(self):
        self.assertEqual(ui_standards.split_selectors('.cta:where(:hover, :not(.x)), .b[data-x="a,b"]'),
                         ['.cta:where(:hover, :not(.x))', '.b[data-x="a,b"]'])
        self.assertEqual(ui_standards.split_selectors(r'.w-\(x, .cta:hover'), [r'.w-\(x', '.cta:hover'])
        self.assertEqual(ui_standards.control_paint('.cta:where(:hover, :not(.x)) { background: red }', 'cta'),
                         {('.cta:where(:hover, :not(.x))', 'background')})

    def test_shared_control_aliases_and_library_root_imports(self):
        (self.path / 'Home.module.css').write_text('.cta { color: red }\n')
        self.bind_cta(control="IconButton as Button } from '@dcl/one-ui'")
        self.assertEqual(ui_standards.check('HEAD'), [])
        page = self.root / 'library/ui/apps/sites/home'
        page.mkdir(parents=True)
        (page / 'Home.module.css').write_text('.cta { color: red }\n')
        (page / 'Home.tsx').write_text("import { Button } from '../../../index'\n"
                                       "import local from './Home.module.css'\n"
                                       'const home = <Button className={local.cta} />\n')
        issues = ui_standards.check('HEAD')
        self.assertEqual(len(issues), 1, issues)
        self.assertIn('library/ui/apps/sites/home/Home.module.css: .cta sets color', issues[0])

    def test_shared_control_paint_credits_existing_paint_only_in_its_own_state_and_property(self):
        css = self.path / 'Home.module.css'
        self.bind_cta()
        css.write_text('.cta { width: 240px; background: var(--x); color: #fff;\n'
                       '  background-size: cover; outline-offset: 2px }\n.legacy { background: #111 }\n')
        (self.path / 'Old.tsx').write_text("import { Button } from '@dcl/one-ui'\n"
                                           "import local from './Home.module.css'\n"
                                           'const old = <Button className={local.legacy} />\n')
        self.git('add', '.')
        self.commit('resting paint')
        css.write_text(css.read_text() + '.cta:hover { background: pink; color: red }\n'
                       '.cta:focus-visible { outline: 3px solid lime }\n')
        issues = ui_standards.check('HEAD')
        self.assertEqual(len(issues), 3, issues)
        for text in ('.cta:hover sets background', '.cta:hover sets color', '.cta:focus-visible sets outline'):
            self.assertTrue(any(text in issue for issue in issues), text)
        css.write_text('.cta { width: 240px; background: var(--x); color: #fff }\n.cta { opacity: 1 }\n')
        (self.path / 'Old.tsx').unlink()
        issues = ui_standards.check('HEAD')
        self.assertEqual(len(issues), 1, issues)
        self.assertIn('.cta sets opacity', issues[0])
        css.write_text('.cta { width: 240px; background: var(--x); color: #fff }\n'
                       '.promo:hover { background: hotpink }\n')
        (self.path / 'Old.tsx').write_text("import { Button } from '@dcl/one-ui'\n"
                                           "import local from './Home.module.css'\n"
                                           'const promo = <Button className={local.promo} />\n')
        issues = ui_standards.check('HEAD')
        self.assertEqual(len(issues), 1, issues)
        self.assertIn('.promo:hover sets background', issues[0])

    def test_shared_control_layout_longhands_do_not_credit_paint(self):
        css = self.path / 'Home.module.css'
        self.bind_cta()
        css.write_text('.cta { width: 240px; background-size: cover; outline-offset: 2px }\n')
        self.assertEqual(ui_standards.check('HEAD'), [])
        self.git('add', '.')
        self.commit('layout longhands')
        css.write_text('.cta { width: 240px; background-size: cover; outline-offset: 2px;\n'
                       '  background-color: hotpink; outline: 3px solid lime }\n')
        issues = ui_standards.check('HEAD')
        self.assertEqual(len(issues), 2, issues)

    def test_shared_control_paint_released_credit_goes_only_to_a_newly_bound_class(self):
        css = self.path / 'Home.module.css'
        self.bind_cta()
        css.write_text('.cta { color: red }\n.legacy { background: #111 }\n')
        (self.path / 'Old.tsx').write_text("import { Button } from '@dcl/one-ui'\n"
                                           "import local from './Home.module.css'\n"
                                           'const old = <Button className={local.legacy} />\n')
        self.git('add', '.')
        self.commit('two bound classes')
        (self.path / 'Old.tsx').unlink()
        css.write_text('.cta { color: red; background: #111 }\n')
        issues = ui_standards.check('HEAD')
        self.assertEqual(len(issues), 1, issues)
        self.assertIn('.cta sets background', issues[0])

    def test_shared_control_paint_covers_token_overrides_and_nested_states(self):
        self.bind_cta()
        (self.path / 'Home.module.css').write_text(
            '.cta { --dcl-bg-hover: pink; --button-color: red; --gap: 4px; text-shadow: none; all: unset }\n'
            '.cta:where(:hover:not(.x)) { background: red }\n')
        issues = ui_standards.check('HEAD')
        self.assertEqual(len(issues), 5, issues)
        for text in ('sets --dcl-bg-hover', 'sets --button-color', 'sets text-shadow', 'sets all',
                     '.cta:where(:hover:not(.x)) sets background'):
            self.assertTrue(any(text in issue for issue in issues), text)

    def test_shared_control_paint_leaves_the_in_world_shop_to_the_hud_kit(self):
        shop = self.root / 'library/ui/apps/shop'
        (shop / 'ui').mkdir(parents=True)
        for path in ('ui/Card.tsx', 'InWorldShop.tsx', 'Web.tsx'):
            (shop / path).write_text("import { Button } from '../../index'\n".replace('../../', '../../../' if '/' in path else '../../')
                                     + "import local from './Home.module.css'\n"
                                     'const action = <Button className={local.cta} />\n')
            (shop / posixpath.dirname(path) / 'Home.module.css').write_text('.cta { color: red }\n')
        issues = ui_standards.check('HEAD')
        self.assertEqual(len(issues), 1, issues)
        self.assertIn('in library/ui/apps/shop/Web.tsx', issues[0])

    def test_library_app_relative_control_import_and_component_owned_variants(self):
        css = '.action:hover { background-color: pink }'
        shared = self.root / 'library/ui/components/JumpInCTA'
        shared.mkdir(parents=True)
        (shared / 'JumpInCTA.tsx').write_text("import styles from './JumpInCTA.module.css'\n"
                                              'export const JumpInCTA = () => <a className={styles.action} />')
        (shared / 'JumpInCTA.module.css').write_text(css)
        page = self.root / 'library/ui/apps/sites/home'
        page.mkdir(parents=True)
        (page / 'Home.tsx').write_text("import { JumpInCTA } from '../../../components/JumpInCTA/JumpInCTA'\n"
                                       "import styles from './Home.module.css'\n"
                                       'const action = <JumpInCTA className={styles.action} />')
        (page / 'Home.module.css').write_text(css)
        issues = ui_standards.check('HEAD')
        self.assertEqual(len(issues), 1)
        self.assertIn('library/ui/apps/sites/home/Home.module.css: .action:hover', issues[0])

    def check_in_locale(self, encoding):
        """check('HEAD') in a child interpreter whose locale encoding is `encoding`, as Windows' cp1252 is, with
        UTF-8 mode off so the host's PYTHONUTF8 cannot mask a git read that decodes with the locale."""
        program = ('import json, locale, sys\n'
                   f'locale.getencoding = locale.getpreferredencoding = lambda *_: {encoding!r}\n'
                   'sys.path.insert(0, sys.argv[1])\n'
                   'import ui_standards\n'
                   'from pathlib import Path\n'
                   'ui_standards.ROOT = Path(sys.argv[2])\n'
                   'print(json.dumps(ui_standards.check("HEAD")))\n')
        result = subprocess.run([sys.executable, '-X', 'utf8=0', '-c', program, str(SCRIPT.parent), str(self.root)],
                                cwd=self.root, capture_output=True, encoding='utf-8', errors='replace')
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout)

    def commit(self, message):
        self.git('-c', 'user.name=Test', '-c', 'user.email=test@example.invalid', '-c', 'commit.gpgsign=false',
                 'commit', '--allow-empty', '-qm', message)

    def kit(self, *components, ceiling=None):
        """Commit a kit with these component files and, when given, its recorded ceiling."""
        kit = self.root / ui_standards.KIT_PATHS[0]
        kit.mkdir(parents=True, exist_ok=True)
        for name in components:
            (kit / name).write_text('')
        if ceiling is not None:
            self.write_ceiling({**dict.fromkeys(ui_standards.KIT_PATHS, 0), ui_standards.KIT_PATHS[0]: ceiling})
        self.git('add', '-A')
        self.commit('kit')
        return kit

    def write_ceiling(self, ceiling):
        file = self.root / ui_standards.KIT_FILE
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(json.dumps(ceiling))

    def test_kit_ceiling_counts_tracked_files_only(self):
        kit = self.kit('Button.tsx', ceiling=1)
        (kit / 'Scratch.tsx').write_text('')
        self.assertEqual(ui_standards.kit_ceiling('HEAD'), [])
        self.git('add', '-N', str(kit / 'Scratch.tsx'))
        self.assertEqual(len(ui_standards.kit_ceiling('HEAD')), 1)

    def test_kit_ceiling_fails_on_a_ceiling_raised_by_hand_above_the_base(self):
        kit = self.kit('Button.tsx', ceiling=1)
        (kit / 'Added.tsx').write_text('')
        self.git('add', '-A')
        self.write_ceiling({**dict.fromkeys(ui_standards.KIT_PATHS, 0), ui_standards.KIT_PATHS[0]: 2})
        self.assertEqual(ui_standards.kit_ceiling('HEAD'), [
            f'{ui_standards.KIT_PATHS[0]}: 2 is above the recorded ceiling of 1; a ceiling is never raised',
            f'{ui_standards.KIT_PATHS[0]}: 2 component files, the base revision has 1; a kit only shrinks'])

    def test_kit_ceiling_writer_refuses_a_raise_even_after_the_file_is_deleted(self):
        kit = self.kit('Button.tsx', ceiling=1)
        (kit / 'Added.tsx').write_text('')
        self.git('add', '-A')
        file = self.root / ui_standards.KIT_FILE
        self.assertEqual(len(ui_standards.kit_ceiling('HEAD', write=True)), 1)
        file.unlink()
        self.assertEqual(len(ui_standards.kit_ceiling('HEAD', write=True)), 1)
        self.assertFalse(file.exists())

    def test_kit_ceiling_writer_lowers_the_ceiling_and_records_a_kit_the_base_lacks(self):
        kit = self.kit('Button.tsx', 'Modal.tsx', ceiling=2)
        (kit / 'Modal.tsx').unlink()
        self.assertEqual(ui_standards.kit_ceiling('HEAD'), [])
        self.assertEqual(ui_standards.kit_ceiling('HEAD', write=True), [])
        self.assertEqual(ui_standards.kit_ceiling('HEAD'), [])
        self.assertEqual(json.loads((self.root / ui_standards.KIT_FILE).read_text())[ui_standards.KIT_PATHS[0]], 1)

    def test_kit_ceiling_fails_when_a_kit_grows_back_under_a_ceiling_a_removal_did_not_lower(self):
        kit = self.kit('Button.tsx', 'Modal.tsx', ceiling=2)
        (kit / 'Modal.tsx').unlink()
        self.git('add', '-A')
        self.commit('remove a component and keep the ceiling')
        self.assertEqual(ui_standards.kit_ceiling('HEAD'), [])
        (kit / 'Tabs.tsx').write_text('')
        self.git('add', '-A')
        self.assertEqual(ui_standards.kit_ceiling('HEAD'), [
            f'{ui_standards.KIT_PATHS[0]}: 2 component files, the base revision has 1; a kit only shrinks'])

    def test_kit_ceiling_lets_one_component_replace_another_and_a_kit_the_base_did_not_cap_grow(self):
        kit = self.kit('Button.tsx', ceiling=1)
        (kit / 'Button.tsx').unlink()
        (kit / 'Tabs.tsx').write_text('')
        self.git('add', '-A')
        self.assertEqual(ui_standards.kit_ceiling('HEAD'), [])
        self.assertEqual(ui_standards.grown_kits({}, {'kit': 1}, {'kit': 3}), [])
        self.assertEqual(ui_standards.grown_kits({'kit': 3}, {'kit': 1}, {'kit': 1}), [])

    def test_kit_ceiling_passes_when_the_base_records_none_and_fails_when_the_file_is_missing(self):
        self.kit('Button.tsx')
        with self.assertRaises(ValueError):
            ui_standards.kit_ceiling('HEAD')
        self.write_ceiling({**dict.fromkeys(ui_standards.KIT_PATHS, 0), ui_standards.KIT_PATHS[0]: 1})
        self.assertEqual(ui_standards.kit_ceiling('HEAD'), [])

    BUTTON = 'export const Pick = () => <button type="button">Pick</button>\n'

    def shop(self, files, ceiling=None):
        """Commit these Shop component files (name to source) and, when given, the recorded control ceiling."""
        shop = self.root / ui_standards.CONTROL_PATHS[0]
        for name, text in files.items():
            (shop / name).parent.mkdir(parents=True, exist_ok=True)
            (shop / name).write_text(text)
        if ceiling is not None:
            self.write_control_ceiling(ceiling)
        self.git('add', '-A')
        self.commit('shop')
        return shop

    def write_control_ceiling(self, total):
        file = self.root / ui_standards.CONTROL_FILE
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(json.dumps({**dict.fromkeys(ui_standards.CONTROL_PATHS, 0), ui_standards.CONTROL_PATHS[0]: total}))

    def test_base_control_sources_read_every_name_at_the_base_and_fail_on_a_missing_blob(self):
        # One batch by object id: a name with a space, a non-ASCII letter or a newline (not on Windows, which refuses
        # one) reads as `git show` reads it, and two files with the same bytes read once.
        files = {'market/With space.tsx': self.BUTTON, 'market/Caf\u00e9.tsx': '<input placeholder="Caf\u00e9" />\n',
                 'market/Same.tsx': self.BUTTON}
        if sys.platform != 'win32':
            files['market/Two\nlines.tsx'] = '<select />\n'
        # Bytes that are not UTF-8 read as ui_standards.git reads them, with surrogateescape.
        raw = self.root / ui_standards.CONTROL_PATHS[0] / 'market/Latin.tsx'
        raw.parent.mkdir(parents=True, exist_ok=True)
        raw.write_bytes(b'<textarea title="Caf\xe9" />\n')
        shop = self.shop(files)
        (shop / 'market/With space.tsx').write_text('changed after the base\n')
        read = ui_standards.base_control_sources('HEAD')
        latin = f'{ui_standards.CONTROL_PATHS[0]}/market/Latin.tsx'
        self.assertEqual(read, {**{f'{ui_standards.CONTROL_PATHS[0]}/{name}': text for name, text in files.items()},
                                latin: '<textarea title="Caf\udce9" />\n'})
        self.assertEqual(read, {name: ui_standards.git('show', f'HEAD:{name}') for name in read})
        listing = self.git('ls-tree', '-r', '-z', 'HEAD', '--', ui_standards.CONTROL_PATHS[0])
        gone = listing.replace(listing.split('\t', 1)[0].split()[2], '0' * 40, 1)
        real = ui_standards.git
        with patch.object(ui_standards, 'git', lambda *args: gone if args[0] == 'ls-tree' else real(*args)):
            with self.assertRaisesRegex(ValueError, 'did not return blob 0{40}'):
                ui_standards.base_control_sources('HEAD')

    def test_base_control_sources_end_lines_as_the_working_tree_reads_them(self):
        # git() and read_text read with universal newlines: a CRLF or a lone CR ends a line, and a line comment with it.
        # The batch reads each blob the same way, and the blob after them still starts at its own offset.
        self.git('config', 'core.autocrlf', 'false')
        root = ui_standards.CONTROL_PATHS[0]
        sources = {'market/Crlf.tsx': b'// a note\r\nexport const A = () => <button type="button">A</button>\r\n',
                   'market/Lone.tsx': b'// a note\rexport const B = () => <button type="button">B</button>\r',
                   'market/Next.tsx': self.BUTTON.encode()}
        for name, raw in sources.items():
            (self.root / root / name).parent.mkdir(parents=True, exist_ok=True)
            (self.root / root / name).write_bytes(raw)
        self.write_control_ceiling(3)
        self.git('add', '-A')
        self.commit('line ends')
        read = ui_standards.base_control_sources('HEAD')
        self.assertEqual(read, {f'{root}/{name}': raw.decode().replace('\r\n', '\n').replace('\r', '\n')
                                for name, raw in sources.items()})
        counts = ui_standards.control_file_counts(read)
        self.assertEqual(counts, ui_standards.control_file_counts(ui_standards.tracked_control_sources()))
        self.assertEqual(sum(counts.values()), 3)
        # The tree is the base: nothing gained, nothing to report.
        self.assertEqual(ui_standards.control_ceiling('HEAD'), [])

    def test_base_control_sources_refuse_a_record_the_batch_cuts_short(self):
        self.shop({'market/Account.tsx': self.BUTTON, 'market/Store.tsx': self.BUTTON.replace('Pick', 'Drop')})
        listing = self.git('ls-tree', '-r', '-z', 'HEAD', '--', ui_standards.CONTROL_PATHS[0])
        oids = [entry.split('\t', 1)[0].split()[2] for entry in listing.split('\0') if entry]
        first = f'{oids[0]} blob 3\nabc\n'.encode()
        cases = {
            'a final blob shorter than it declares': (first + f'{oids[1]} blob 50\nabc'.encode(),
                                                      f'blob {oids[1]} of HEAD: it declares 50 bytes and 3 follow'),
            'a header with no line end': (first + f'{oids[1]} blob 3'.encode(),
                                          f'blob {oids[1]} of HEAD: no line end after its header'),
            'a blob with no line end after it': (first + f'{oids[1]} blob 3\nabc'.encode(),
                                                 f'blob {oids[1]} of HEAD: no line end after its 3 bytes'),
        }
        real = subprocess.run
        for case, (stdout, message) in cases.items():
            def batch(args, *rest, **kwargs):
                if args[:3] == ['git', 'cat-file', '--batch']:
                    return subprocess.CompletedProcess(args, 0, stdout, b'')
                return real(args, *rest, **kwargs)
            with self.subTest(case), patch.object(ui_standards.subprocess, 'run', batch):
                with self.assertRaisesRegex(ValueError, re.escape(message)):
                    ui_standards.base_control_sources('HEAD')

    def test_control_ceiling_counts_tracked_files_only_and_skips_tests(self):
        shop = self.shop({'market/Account.tsx': self.BUTTON}, ceiling=1)
        (shop / 'market/Scratch.tsx').write_text(self.BUTTON)
        (shop / 'market/Account.test.tsx').write_text(self.BUTTON)
        self.git('add', str(shop / 'market/Account.test.tsx'))
        self.assertEqual(ui_standards.control_ceiling('HEAD'), [])
        self.git('add', '-N', str(shop / 'market/Scratch.tsx'))
        self.assertEqual(ui_standards.control_ceiling('HEAD'), [
            f'{ui_standards.CONTROL_PATHS[0]}: 2 raw controls, the ceiling is 1; build them from the @dcl/one-ui '
            f'components instead ({ui_standards.CONTROL_PATHS[0]}/market/Scratch.tsx: 1, the base revision 0)'])

    def test_control_ceiling_fails_on_a_ceiling_raised_by_hand_above_the_base(self):
        shop = self.shop({'market/Account.tsx': self.BUTTON}, ceiling=1)
        (shop / 'seller/Store.tsx').parent.mkdir(parents=True)
        (shop / 'seller/Store.tsx').write_text(self.BUTTON)
        self.write_control_ceiling(2)
        self.git('add', '-A')
        root = ui_standards.CONTROL_PATHS[0]
        self.assertEqual(ui_standards.control_ceiling('HEAD'), [
            f'{root}: 2 is above the recorded ceiling of 1; a ceiling is never raised',
            f'{root}: 2 raw controls, the base revision has 1; raw controls only go down'
            f' ({root}/seller/Store.tsx: 1, the base revision 0)'])

    def test_control_ceiling_writer_refuses_a_raise_even_after_the_file_is_deleted(self):
        shop = self.shop({'market/Account.tsx': self.BUTTON}, ceiling=1)
        (shop / 'market/Account.tsx').write_text(self.BUTTON + self.BUTTON.replace('Pick', 'Drop'))
        file = self.root / ui_standards.CONTROL_FILE
        self.assertEqual(len(ui_standards.control_ceiling('HEAD', write=True)), 1)
        file.unlink()
        self.assertEqual(len(ui_standards.control_ceiling('HEAD', write=True)), 1)
        self.assertFalse(file.exists())

    def test_control_ceiling_writer_lowers_the_ceiling(self):
        shop = self.shop({'market/Account.tsx': self.BUTTON * 2}, ceiling=2)
        (shop / 'market/Account.tsx').write_text(self.BUTTON.replace('button', 'Button'))
        self.assertEqual(ui_standards.control_ceiling('HEAD'), [])
        self.assertEqual(ui_standards.control_ceiling('HEAD', write=True), [])
        self.assertEqual(ui_standards.control_ceiling('HEAD'), [])
        self.assertEqual(json.loads((self.root / ui_standards.CONTROL_FILE).read_text()), {ui_standards.CONTROL_PATHS[0]: 0})

    def test_control_ceiling_fails_when_controls_grow_back_under_a_ceiling_a_removal_did_not_lower(self):
        shop = self.shop({'market/Account.tsx': self.BUTTON, 'cart/Line.tsx': '<div role="dialog" />\n'}, ceiling=2)
        (shop / 'cart/Line.tsx').write_text('<Modal />\n')
        self.git('add', '-A')
        self.commit('replace the dialog and keep the ceiling')
        self.assertEqual(ui_standards.control_ceiling('HEAD'), [])
        (shop / 'detail/Notify.tsx').parent.mkdir(parents=True)
        (shop / 'detail/Notify.tsx').write_text('<input type="email" />\n')
        self.git('add', '-A')
        root = ui_standards.CONTROL_PATHS[0]
        self.assertEqual(ui_standards.control_ceiling('HEAD'), [
            f'{root}: 2 raw controls, the base revision has 1; raw controls only go down'
            f' ({root}/detail/Notify.tsx: 1, the base revision 0)'])

    def test_control_ceiling_counts_a_hand_built_button_or_text_field_in_a_new_file(self):
        root = ui_standards.CONTROL_PATHS[0]
        for name, source in (('Buy.tsx', '<div role="button" tabIndex={0} onClick={buy}>Buy</div>\n'),
                             ('Note.tsx', '<div contentEditable role="textbox" />\n')):
            with self.subTest(name=name):
                shop = self.shop({'market/Account.tsx': self.BUTTON}, ceiling=1)
                (shop / 'detail' / name).parent.mkdir(parents=True, exist_ok=True)
                (shop / 'detail' / name).write_text(source)
                self.git('add', '-A')
                self.assertEqual(ui_standards.control_ceiling('HEAD'), [
                    f'{root}: 2 raw controls, the ceiling is 1; build them from the @dcl/one-ui components instead'
                    f' ({root}/detail/{name}: 1, the base revision 0)'])
                self.git('rm', '-q', '--cached', str(shop / 'detail' / name))
                (shop / 'detail' / name).unlink()

    def test_control_ceiling_lets_a_control_move_between_files(self):
        shop = self.shop({'market/Account.tsx': self.BUTTON, 'market/Sidebar.tsx': ''}, ceiling=1)
        (shop / 'market/Account.tsx').write_text('')
        (shop / 'market/Sidebar.tsx').write_text(self.BUTTON)
        self.git('add', '-A')
        self.assertEqual(ui_standards.control_ceiling('HEAD'), [])

    def test_control_ceiling_passes_when_the_base_records_none_and_fails_when_the_file_is_missing(self):
        self.shop({'market/Account.tsx': self.BUTTON})
        with self.assertRaises(ValueError):
            ui_standards.control_ceiling('HEAD')
        self.write_control_ceiling(1)
        self.assertEqual(ui_standards.control_ceiling('HEAD'), [])

    def test_untracked_unicode_styles_fail_then_module_passes(self):
        (self.path / 'Botón.tsx').write_text('export const Button = () => null\n')
        style = self.path / 'botón.css'
        style.write_text('.root {}\n')
        self.assertTrue(ui_standards.check('HEAD'))
        style.rename(self.path / 'botón.module.css')
        self.assertEqual(ui_standards.check('HEAD'), [])

    def test_tracked_non_ascii_path_is_checked(self):
        (self.path / 'Botón.tsx').write_text("import styled from 'styled-components'\n")
        self.git('add', '.')
        self.assertEqual(ui_standards.check('HEAD'), ['apps/sites/src/Botón.tsx: new CSS-in-JS imports are not allowed'])

    def test_non_ascii_paths_are_read_as_utf8_whatever_the_locale_encoding(self):
        (self.path / 'Botón.tsx').write_text("import styled from 'styled-components'\n")
        self.git('add', '.')
        (self.path / 'menú.css').write_text('.root {}\n')
        (self.path / 'Menú.tsx').write_text('export const Menu = () => null\n')
        self.assertEqual(self.check_in_locale('cp1252'), [
            'apps/sites/src/menú.css: new component styles must use .module.css',
            'apps/sites/src/Botón.tsx: new CSS-in-JS imports are not allowed'])

    def test_tracked_non_utf8_source_does_not_stop_the_check(self):
        (self.path / 'Latin.tsx').write_bytes(b"// caf\xe9\nimport styled from 'styled-components'\n")
        self.git('add', '.')
        self.assertEqual(ui_standards.check('HEAD'), ['apps/sites/src/Latin.tsx: new CSS-in-JS imports are not allowed'])

    def test_renamed_stylesheet_is_checked(self):
        (self.path / 'Chat.tsx').write_text('export const Chat = () => null\n')
        (self.path / 'Chat.module.css').write_text('.root {}\n')
        self.git('add', '.')
        self.commit('component')
        base = self.git('rev-parse', 'HEAD').strip()
        self.git('mv', 'apps/sites/src/Chat.module.css', 'apps/sites/src/Chat.css')
        self.assertEqual(ui_standards.check('HEAD'), ['apps/sites/src/Chat.css: new component styles must use .module.css'])
        self.commit('rename')
        self.assertEqual(ui_standards.check(base), ['apps/sites/src/Chat.css: new component styles must use .module.css'])

    def test_moving_an_existing_plain_stylesheet_passes(self):
        (self.path / 'Button.tsx').write_text('export const Button = () => null\n')
        (self.path / 'Button.css').write_text('.root {}\n')
        self.git('add', '.')
        self.commit('legacy')
        self.git('mv', 'apps/sites/src', 'apps/sites/moved')
        self.assertEqual(ui_standards.check('HEAD'), [])

    def test_added_line_inside_existing_multi_line_import_is_checked(self):
        component = self.path / 'Panel.tsx'
        component.write_text("import {\n  Box,\n} from '@mui/material'\n")
        self.git('add', '.')
        self.commit('panel')
        component.write_text("import {\n  Box,\n  styled,\n} from '@mui/material'\n")
        self.assertEqual(ui_standards.check('HEAD'), ['apps/sites/src/Panel.tsx: new CSS-in-JS imports are not allowed'])

    def test_changing_only_the_from_line_is_checked(self):
        component = self.path / 'Panel.tsx'
        component.write_text("import {\n  Box,\n  styled,\n} from './theme'\n")
        self.git('add', '.')
        self.commit('panel')
        component.write_text("import {\n  Box,\n  styled,\n} from '@mui/material'\n")
        self.assertEqual(ui_standards.check('HEAD'), ['apps/sites/src/Panel.tsx: new CSS-in-JS imports are not allowed'])

    def test_existing_import_is_not_reported_as_new(self):
        component = self.path / 'Legacy.tsx'
        component.write_text("import styled from 'styled-components'\nexport const A = styled.div``\n")
        self.git('add', '.')
        self.commit('legacy')
        component.write_text("import styled from 'styled-components'\nexport const A = styled.div``\nexport const B = styled.span``\n")
        self.assertEqual(ui_standards.check('HEAD'), [])

    def test_imported_files_pass_only_when_added(self):
        (self.root / 'tooling').mkdir()
        (self.root / ui_standards.IMPORTED).write_text('# imported\napps/sites/src/Old.tsx\napps/sites/src/Old.css\n')
        component = self.path / 'Old.tsx'
        component.write_text("import styled from 'styled-components'\n")
        (self.path / 'Old.css').write_text('.root {}\n')
        (self.path / 'New.tsx').write_text("import styled from 'styled-components'\n")
        self.git('add', '.')
        self.assertEqual(ui_standards.check('HEAD'), ['apps/sites/src/New.tsx: new CSS-in-JS imports are not allowed'])
        self.commit('import')
        component.write_text("import styled from 'styled-components'\nimport { css } from '@emotion/css'\n")
        self.assertEqual(ui_standards.check('HEAD'), ['apps/sites/src/Old.tsx: new CSS-in-JS imports are not allowed'])

    def test_import_list_cannot_grow_or_be_deleted_after_it_exists(self):
        (self.root / 'tooling').mkdir()
        listing = self.root / ui_standards.IMPORTED
        listing.write_text('apps/sites/src/Old.tsx\n')
        (self.path / 'Old.tsx').write_text("import styled from 'styled-components'\n")
        self.git('add', '.')
        self.commit('import')
        listing.write_text('apps/sites/src/Old.tsx\napps/sites/src/New.tsx\n')
        (self.path / 'New.tsx').write_text("import styled from 'styled-components'\n")
        self.assertEqual(ui_standards.check('HEAD'), [
            f'{ui_standards.IMPORTED}: paths can\'t be added to the import list',
            'apps/sites/src/New.tsx: new CSS-in-JS imports are not allowed',
        ])
        listing.unlink()
        self.assertEqual(ui_standards.check('HEAD')[0], f'{ui_standards.IMPORTED}: the import list can\'t be deleted; empty it instead')
        listing.write_text('')
        (self.path / 'New.tsx').unlink()
        self.assertEqual(ui_standards.check('HEAD'), [])

    def test_listed_path_deleted_then_re_added_is_checked(self):
        (self.root / 'tooling').mkdir()
        (self.root / ui_standards.IMPORTED).write_text('apps/sites/src/Old.tsx\n')
        component = self.path / 'Old.tsx'
        component.write_text("import styled from 'styled-components'\n")
        self.git('add', '.')
        self.commit('import')
        self.git('rm', '-q', 'apps/sites/src/Old.tsx')
        self.commit('delete')
        self.path.mkdir(parents=True, exist_ok=True)
        component.write_text("import styled from 'styled-components'\n")
        self.git('add', '.')
        self.assertEqual(ui_standards.check('HEAD'), ['apps/sites/src/Old.tsx: new CSS-in-JS imports are not allowed'])

    def test_colored_diff_config_does_not_hide_added_lines(self):
        self.git('config', 'color.diff', 'always')
        component = self.path / 'Card.tsx'
        component.write_text('export const Card = () => null\n')
        self.git('add', '.')
        self.commit('card')
        component.write_text("import styled from 'styled-components'\nexport const Card = () => null\n")
        self.assertEqual(ui_standards.check('HEAD'), ['apps/sites/src/Card.tsx: new CSS-in-JS imports are not allowed'])

    def test_renaming_a_global_stylesheet_into_a_component_stylesheet_fails(self):
        (self.path / 'Card.tsx').write_text('export const Card = () => null\n')
        (self.path / 'global.css').write_text('.root {}\n')
        self.git('add', '.')
        self.commit('global')
        self.git('mv', 'apps/sites/src/global.css', 'apps/sites/src/Card.css')
        self.assertEqual(ui_standards.check('HEAD'), ['apps/sites/src/Card.css: new component styles must use .module.css'])

    def test_non_utf8_source_does_not_stop_the_check(self):
        (self.path / 'Latin.tsx').write_bytes(b"// caf\xe9\nimport styled from 'styled-components'\n")
        self.assertEqual(ui_standards.check('HEAD'), ['apps/sites/src/Latin.tsx: new CSS-in-JS imports are not allowed'])

    def test_shallow_clone_without_history_is_an_error(self):
        (self.path / 'Card.tsx').write_text('export const Card = () => null\n')
        self.git('add', '.')
        self.commit('card')
        shallow = Path(self.directory.name) / 'shallow'
        subprocess.run(['git', 'clone', '-q', '--depth', '1', f'file://{self.root}', str(shallow)], check=True,
                       capture_output=True)
        with patch.object(ui_standards, 'ROOT', shallow):
            with self.assertRaises(ValueError):
                ui_standards.check('0' * 40)

    def test_missing_origin_main_warns(self):
        with patch('sys.stderr') as stderr:
            self.assertEqual(ui_standards.default_base(), 'HEAD')
        self.assertIn('origin/main is not available', ''.join(call.args[0] for call in stderr.write.call_args_list))

    def test_staged_snapshot_does_not_read_unstaged_or_untracked_files(self):
        component = self.path / 'Button.tsx'
        component.write_text("import styled from 'styled-components'\n")
        self.git('add', '.')
        component.write_text('export const Button = () => null\n')
        self.assertTrue(ui_standards.check('HEAD', staged=True))
        self.git('add', '.')
        (self.path / 'Unrelated.css').write_text('untracked')
        self.assertEqual(ui_standards.check('HEAD', staged=True), [])

    def test_default_base_includes_committed_branch_changes(self):
        self.git('update-ref', 'refs/remotes/origin/main', 'HEAD')
        (self.path / 'Button.tsx').write_text("import styled from 'styled-components'\n")
        self.git('add', '.')
        self.commit('change')
        self.assertTrue(ui_standards.check(ui_standards.default_base()))

    def test_zero_or_unknown_revision_falls_back(self):
        self.assertEqual(ui_standards.resolve_base('0' * 40), 'HEAD')
        self.assertEqual(ui_standards.resolve_base('f' * 40), 'HEAD')
        (self.path / 'Card.tsx').write_text("import styled from 'styled-components'\n")
        self.git('add', '.')
        self.commit('card')
        self.assertEqual(ui_standards.resolve_base('0' * 40), 'HEAD~1')
        self.assertTrue(ui_standards.check('0' * 40))

    def test_option_like_base_is_rejected(self):
        with self.assertRaises(ValueError):
            ui_standards.check('--output=/dev/null')


if __name__ == '__main__':
    unittest.main()

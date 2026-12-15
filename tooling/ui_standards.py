#!/usr/bin/env python3
r"""Check mechanically detectable violations in changed web UI files.

The changed-files gate checks CSS-in-JS imports, same-name component stylesheets
and local paint on direct CSS Module classes passed to shared buttons. See
docs/ui-standards.md for the checked surfaces and the limits of the binding check.

`--tokens PATH...` is a report instead of a check (exit 0): for every stylesheet
and CSS Module under the given paths it counts the raw colour literals (hex,
rgb/rgba, hsl/hsla and named colours other than transparent, currentColor and
inherit), the px lengths equal to a `--dcl-space-*` or `--dcl-radius-*` token,
the `font-family` declarations, the `var(--dcl-` uses and the `no token` drift
comments, then prints the totals. It measures how far a surface has moved onto
the shared foundations (docs/ui-standards.md, "Verification").

`--token-floor` is a check: for every stylesheet under FLOOR_PATHS it fails when
the `var(--dcl-` uses drop below, or the `var()` reads of a legacy property
from the Scene CLI primitives stylesheet rise above, what tooling/ui-token-floor.json
records (a stylesheet it does not list may use no primitives property), and
when the file records a stylesheet that is not there, so a move or a removal
is a reviewed change of the floor. `--write-token-floor` records the current
counts after a deliberate change; it leaves out a stylesheet with no use of
either kind, which is the floor of an unlisted one.

`--shared-imports` is a check over the whole tree: a script under apps/, library/
(outside library/ui itself) or tooling/ that names a `@dcl/one-ui/<path>` module
fails, because shared UI comes only from the `@dcl/one-ui` entry
(docs/ui-standards.md, "Shared UI: library/ui"). Public stylesheets keep their paths. In-world Shop
and HUD modules that require host aliases can use their app subpaths. Only the
listed Shop adapters and AvatarStage test import the public web preview entry.
Its internal modules and stylesheets are private, including for HUD consumers.
A script under apps/ that imports a library/ui module by a relative path
(`import`, `export ... from`, `import()`, `require()`, `vi.mock()`) fails the same
way; stylesheets and the Node-only build, capture and Figma review tooling listed
in SHARED_RELATIVE_TOOLING keep their paths, and so does the capture runner
(CAPTURE_TOOLING) in the Sites capture tooling only.

`--kit-ceiling` is a check: for every component kit under KIT_PATHS (app-owned
kits whose consumers can already import library/ui/components) it fails when the
number of tracked component files is above what tooling/ui-kit-ceiling.json
records or above the kit's count at the base revision (`--base`, default: the
merge base with origin/main), and when that file records a higher ceiling than
the base revision's. A kit may only shrink, whether or not a removal lowered the
ceiling. After removing a component, `--write-kit-ceiling` records the current
counts; it refuses one above the recorded or the base ceiling. A count below the
ceiling passes, so two changes that lower the same ceiling cannot fail the
default branch together (docs/adr/2026-11-24-library-ui-single-source.md).

`--control-ceiling` is the same check for the raw controls of the app code under
CONTROL_PATHS (the web Shop, which builds its controls from @dcl/one-ui): it
counts each `<button>`, `<input>`, `<select>` and `<textarea>` element and each
hand-built ARIA widget role (button, textbox, dialog, tab, tablist, tabpanel,
switch, listbox, tooltip and the like) in the tracked component files, tests
aside, and fails when a path's total is above what tooling/ui-control-ceiling.json
records or above its total at the base revision, and when that file records a
higher ceiling than the base revision's, even if the current total fits under it.
A failure names the files that gained raw controls. Moving a control between
files passes. After removing raw controls, `--write-control-ceiling` records the
current totals; it refuses one above the recorded or the base ceiling. The count
reads source text with comments removed (CONTROL_TOKEN): a comment opens only at
a line's start or after whitespace, a bracket, `;`, `,` or `=`, so a `//` or `/*`
inside a regex literal after other characters (`/^https:\/\//`) or a URL in JSX
text is code, and a single quote right after a word (an apostrophe in JSX text)
opens no string. It is a measure, not a parser. A comment right after any other
character, whether code, an operator or a keyword (`x// …`, `ok &&// …`,
`return/* … */`), is read as code and its controls count. A `/*` right after a
bracket inside a regex literal (`/[/*]/`) opens a comment that can hide a later
real control. A quote in JSX text that closes on the same line can be misread.
An unmatched backtick in a regex literal or JSX text opens a template literal
that can run on past later lines, so the controls after it may not be counted.
"""
import argparse
import json
import posixpath
import re
import subprocess
import sys
from pathlib import Path, PurePosixPath

ROOT = Path(__file__).resolve().parent.parent
SCRIPT_EXTENSIONS = ('.ts', '.tsx', '.js', '.jsx', '.mjs', '.cjs')
EXTENSIONS = SCRIPT_EXTENSIONS + ('.css',)
COMPONENT_EXTENSIONS = ('.tsx', '.jsx')
UI_ROOTS = ('apps/', 'library/ui/', 'rendering/bevy-explorer/source/react-web/')
# Under apps/ but not web UI: the scene SDK toolchain's scripts, scene templates and fixtures.
NON_WEB_ROOTS = ('apps/dcl-scene-cli/scripts/', 'apps/dcl-scene-cli/src/templates/', 'apps/dcl-scene-cli/testdata/')
# Application entry stylesheets (App.css, index.css, main.css directly in an app's src/) are global by design.
ENTRY_STYLESHEETS = ('app', 'index', 'main')
ENTRY_DIRECTORY = re.compile(r'^(?:apps/[^/]+/src|rendering/bevy-explorer/source/react-web/src)/[^/]+$')
# Files that already broke these rules when a whole project was imported (apps/creator-hub,
# docs/adr/2026-11-09-creator-hub-in-dcl-one.md). They pass only as the files that change adds;
# any later change to one is checked like every other file. The list is read from the base revision,
# so nothing can be added to it after the change that created it, and only that change is exempted
# (imported_paths).
IMPORTED = 'tooling/ui-standards-imported.txt'
ZERO_SHA = re.compile(r'^0+$')
COMMIT_SHA = re.compile(r'^[0-9a-f]{40}$')
CSS_IN_JS_MODULE = re.compile(r'^(?:styled-components|@emotion/(?:styled|react|css)|@mui/(?:material/styles|system)/styled|@mui/styled-engine(?:-sc)?)(?:/.*)?$')
MUI_MODULE = re.compile(r'^(?:@mui/material(?:/styles)?|@mui/system|decentraland-ui2)$')
TOKEN = re.compile(
    r"(?P<comment>//[^\n]*|/\*.*?(?:\*/|\Z))"
    r"|(?P<string>'(?:\\.|[^'\\\n])*'|\"(?:\\.|[^\"\\\n])*\"|`(?:\\.|[^`\\])*`)"
    r"|(?P<word>[A-Za-z_$][\w$]*)"
    r"|(?P<punct>\S)",
    re.S,
)


def is_ui_source(path):
    return path.endswith(EXTENSIONS) and path.startswith(UI_ROOTS) and not path.startswith(NON_WEB_ROOTS)


def tokens(text):
    """Split source into words, punctuation and string literals, dropping comments."""
    result = []
    for match in TOKEN.finditer(text):
        kind = match.lastgroup
        if kind == 'comment':
            continue
        value = match.group()
        result.append((kind, value[1:-1] if kind == 'string' else value))
    return result


STATEMENT_WORDS = {'const', 'let', 'var', 'function', 'class', 'return', 'if', 'for', 'while', 'switch',
                   'interface', 'enum', 'default', 'export', 'import', 'await', 'async', 'new'}
EMOTION_PRAGMA = re.compile(r'@jsxImportSource\s+@emotion/react\b')


def import_clause(items, start):
    """Read an import/export clause from items[start:] up to its specifier.

    Returns (names, specifier) or None when the statement is not a module import or re-export.
    Braces may span lines; outside them, a statement keyword ends the clause, so code without
    semicolons does not run into the next statement.
    """
    names = []
    depth = 0
    previous = None
    for kind, value in items[start:]:
        if kind == 'string':
            if previous == ('word', 'from') or (previous is None and not names):
                return names, value
            return None
        if kind == 'punct' and value == ';':
            return None
        if kind == 'punct' and value == '{':
            depth += 1
        elif kind == 'punct' and value == '}':
            depth -= 1
        elif kind == 'word':
            if depth == 0 and value in STATEMENT_WORDS and value != 'default':
                return None
            names.append(value)
        elif kind == 'punct' and value == '*':
            names.append(value)
        previous = (kind, value)
    return None


def destructured_before(items, index):
    """Names destructured on the left of `= [await] require(...)` / `= await import(...)`."""
    cursor = index - 1
    if cursor >= 0 and items[cursor] == ('word', 'await'):
        cursor -= 1
    if cursor < 0 or items[cursor] != ('punct', '='):
        return set()
    cursor -= 1
    if cursor < 0 or items[cursor] != ('punct', '}'):
        return set()
    names = set()
    while cursor >= 0 and items[cursor] != ('punct', '{'):
        if items[cursor][0] == 'word':
            names.add(items[cursor][1])
        cursor -= 1
    return names


def forbidden_imports(text):
    """Return the module specifiers of the CSS-in-JS imports in source text."""
    found = ['@emotion/react (jsxImportSource)'] if EMOTION_PRAGMA.search(text) else []
    items = tokens(text)
    namespaces = set()
    for index, (kind, value) in enumerate(items):
        if kind != 'word' or value not in ('import', 'export', 'require'):
            continue
        if index and items[index - 1] == ('punct', '.'):
            continue
        following = items[index + 1:index + 3]
        if following and following[0] == ('punct', '('):
            if len(following) > 1 and following[1][0] == 'string':
                specifier = following[1][1]
                if CSS_IN_JS_MODULE.match(specifier) or (
                        MUI_MODULE.match(specifier) and 'styled' in destructured_before(items, index)):
                    found.append(specifier)
            continue
        if value == 'require':
            continue
        clause = import_clause(items, index + 1)
        if clause is None:
            continue
        names, specifier = clause
        if CSS_IN_JS_MODULE.match(specifier) or ('styled' in names and MUI_MODULE.match(specifier)):
            found.append(specifier)
        elif MUI_MODULE.match(specifier) and names[:2] == ['*', 'as'] and len(names) > 2:
            namespaces.add(names[2])
    for namespace in sorted(namespaces):
        uses_styled = any(items[i][0] == 'word' and items[i][1] == namespace and items[i + 1] == ('punct', '.')
                          and items[i + 2] == ('word', 'styled') for i in range(len(items) - 2))
        if uses_styled:
            found.append(f'{namespace}.styled')
    return found


def mentions_css_in_js(text):
    """Whether added text could belong to a CSS-in-JS import, so the whole file needs a scan."""
    if EMOTION_PRAGMA.search(text):
        return True
    return any((kind == 'word' and value == 'styled')
               or (kind == 'string' and (CSS_IN_JS_MODULE.match(value) or MUI_MODULE.match(value)))
               for kind, value in tokens(text))


def is_component_stylesheet(path, paths):
    if not path.endswith('.css') or path.endswith('.module.css'):
        return False
    if PurePosixPath(path).stem.casefold() in ENTRY_STYLESHEETS and ENTRY_DIRECTORY.match(path):
        return False
    base = path[:-4].casefold()
    normalized = {name.casefold() for name in paths}
    return any(base + extension in normalized for extension in COMPONENT_EXTENSIONS)


def is_plain_stylesheet(path):
    return path.endswith('.css') and not path.endswith('.module.css')


def added_lines(diff):
    """Return the added lines of a unified diff, skipping the file headers."""
    lines = []
    in_hunk = False
    for line in diff.splitlines():
        if line.startswith('@@'):
            in_hunk = True
        elif line.startswith('diff --git'):
            in_hunk = False
        elif in_hunk and line.startswith('+'):
            lines.append(line[1:])
    return lines


def git(*args):
    # Decode as UTF-8, not the locale encoding (cp1252 on Windows): Git writes paths as UTF-8. surrogateescape keeps
    # the bytes of a path or source file that is not valid UTF-8, so the path still opens and the file is still checked.
    return subprocess.run(['git', '-c', 'core.quotePath=false', *args], cwd=ROOT, check=True,
                          capture_output=True, encoding='utf-8', errors='surrogateescape').stdout


def names(command, *args):
    return {name for name in git(*command, '-z', *args).split('\0') if name}


def new_files(diff, base):
    """Paths added since base, plus renames whose old path was not already a plain stylesheet."""
    fields = git(*diff, '--no-color', '--name-status', '-z', '-M', '--diff-filter=AR', '--end-of-options', base, '--').split('\0')
    result = set()
    index = 0
    while index < len(fields) and fields[index]:
        status = fields[index]
        if status.startswith('R'):
            old, new = fields[index + 1], fields[index + 2]
            moved = is_plain_stylesheet(old) and PurePosixPath(old).name == PurePosixPath(new).name
            if not moved:
                result.add(new)
            index += 3
        else:
            result.add(fields[index + 1])
            index += 2
    return result


def verify(revision):
    try:
        git('rev-parse', '--verify', '--quiet', '--end-of-options', f'{revision}^{{commit}}')
        return True
    except subprocess.CalledProcessError:
        return False


def default_base():
    """The merge base with origin/main, so local runs see committed branch changes as CI does."""
    try:
        return git('merge-base', 'HEAD', 'origin/main').strip()
    except subprocess.CalledProcessError:
        print('UI standards: origin/main is not available; checking uncommitted changes only (pass --base)',
              file=sys.stderr)
        return 'HEAD'


def resolve_base(base):
    """Resolve the base revision.

    A push event reports an all-zero SHA for a new ref, and a force push can
    report a commit that is no longer present; both fall back to HEAD~1, or to
    HEAD in a repository with a single commit. Any other unresolvable base is
    an error rather than a silent pass, and so is a shallow clone without the
    history to compare against.
    """
    if not ZERO_SHA.match(base):
        if verify(base):
            return base
        if not COMMIT_SHA.match(base):
            raise ValueError(f'unknown base revision {base!r}')
    if verify('HEAD~1'):
        fallback = 'HEAD~1'
    elif git('rev-parse', '--is-shallow-repository').strip() == 'true':
        raise ValueError(f'base {base!r} is not available in this shallow clone; fetch more history')
    else:
        fallback = 'HEAD'
    print(f'UI standards: base {base!r} is not a reachable commit; comparing with {fallback}', file=sys.stderr)
    return fallback


def parse_imported(text):
    if text is None:
        return None
    return frozenset(line.strip() for line in text.splitlines() if line.strip() and not line.startswith('#'))


def imported_paths(base_text, current_text):
    """The import list's exempt paths, and the issues a change to the list raises.

    Only the change that creates the list (none at base) exempts what it lists. Once the list
    exists, it exempts nothing: a listed path deleted and later re-added is checked like any new
    file. The list can't grow or be deleted afterwards, since deleting it would let the next change
    create it again.
    """
    base_paths = parse_imported(base_text)
    current_paths = parse_imported(current_text)
    if base_paths is None:
        return current_paths or frozenset(), []
    if current_paths is None:
        return frozenset(), [f'{IMPORTED}: the import list can\'t be deleted; empty it instead']
    if current_paths - base_paths:
        return frozenset(), [f'{IMPORTED}: paths can\'t be added to the import list']
    return frozenset(), []


# The library-first Sites and Shop surfaces use these controls both through the public entry and
# directly from library/ui/apps. A component's own CSS and prop-selected variants belong to it.
CONTROL_SURFACES = ('apps/sites/', 'library/ui/apps/sites/', 'library/ui/apps/shop/')
# The in-world Shop follows the Explorer HUD kit (docs/ui-standards.md, Composition), not the library-first rules.
IN_WORLD_SHOP = ('library/ui/apps/shop/ui/', 'library/ui/apps/shop/InWorldShop.tsx', 'library/ui/apps/shop/ShopItems.tsx')
SHARED_CONTROLS = {'Button', 'JumpInCTA', 'ButtonDownload', 'ButtonSplit'}
# Paint longhands only: border width and radius, background size or position and outline offset are dimensions a
# consumer may set. The custom properties are the ones the controls paint from: Button's, ButtonDownload's and
# ButtonSplit's own, and the colour token families they read.
PAINT = re.compile(r'(?:-[a-z]+-)?(?:background(?:-(?:color|image))?|'
                   r'border(?:-(?:top|right|bottom|left|block|inline)(?:-(?:start|end))?)?(?:-(?:color|style))?|'
                   r'border-image(?:-[\w-]+)?|box-shadow|text-shadow|outline(?:-(?:color|style))?|color|opacity|'
                   r'(?:backdrop-)?filter|fill|stroke|all|'
                   r'--(?:button-(?:background|border|color|hover|pressed)|'
                   r'download-(?:background|hover|pressed)|split-(?:fill|hover|pressed)|frame-ring|'
                   r'dcl-(?:bg|border|brand|feedback|neutrals|icon|text|transparencies|primary|action|system)-[\w-]+))', re.I)
# Matches a class on the control itself with optional state classes, pseudo-classes and attributes, and a
# pseudo-element. Combinators, including a space before a descendant's :hover, are deliberately outside this check.
CONTROL_SELECTOR = re.compile(r'\.(?P<name>[\w-]+)(?:\.[\w-]+|:(?!:)[\w-]+(?:\((?:[^()]|\([^()]*\))*\))?|\[[^\]]+\])*'
                              r'(?P<pseudo>::before|::after)?')
CSS_TOKENS = re.compile(r"""/\*.*?(?:\*/|\Z)|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|[^{};'"/]+|.""", re.S)


def shared_control_classes(path, source):
    """Literal className={module.class} on JSX controls whose named import resolves to the library."""
    if '.module.css' not in source or 'className' not in source:
        return set()
    items = tokens(source)
    modules = {}
    controls = set()
    for index, token in enumerate(items[:-1]):
        if token != ('word', 'import'):
            continue
        clause = import_clause(items, index + 1)
        if not clause:
            continue
        names_, spec = clause
        target = posixpath.normpath(posixpath.join(posixpath.dirname(path), spec))
        if spec.startswith('.') and spec.endswith('.module.css') and names_[1:] == ['from']:
            modules[names_[0]] = target
        if items[index + 1] != ('punct', '{'):
            continue
        for position, original in enumerate(names_):
            if original in SHARED_CONTROLS and (spec == '@dcl/one-ui' or
                    target.removesuffix('.tsx') == f'library/ui/components/{original}/{original}' or
                    target.removesuffix('.ts') in ('library/ui', 'library/ui/index')):
                if position and names_[position - 1] == 'as':
                    continue
                alias = names_[position + 1:position + 3]
                controls.add(alias[1] if len(alias) == 2 and alias[0] == 'as' else original)
    if not controls or not modules:
        return set()
    controls = {('word', name) for name in controls}
    bindings = set()
    for index, token in enumerate(items[:-1]):
        if token != ('punct', '<') or items[index + 1] not in controls:
            continue
        depth = 0
        for cursor in range(index + 2, len(items)):
            kind, value = items[cursor]
            if kind == 'punct' and value == '>' and depth == 0:
                break
            if not depth and (kind, value) == ('word', 'className'):
                expr = items[cursor + 1:cursor + 7]
                if (len(expr) == 6 and expr[:2] == [('punct', '='), ('punct', '{')] and
                        expr[2][0] == 'word' and expr[2][1] in modules and expr[3] == ('punct', '.') and
                        expr[4][0] == 'word' and expr[5] == ('punct', '}')):
                    bindings.add((modules[expr[2][1]], expr[4][1]))
            if kind == 'punct':
                depth += (value == '{') - (value == '}')
    return bindings


def normalize_selector(selector):
    """Drop only syntactic whitespace: a descendant combinator and the text of quoted values stay significant."""
    out = []
    depth = 0
    for piece in re.findall(r'"(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\])*\'|[^"\']+', selector):
        if piece[0] in '"\'':
            # One quote style, as formatters rewrite it; the value itself is kept as written.
            out.append(f'"{piece[1:-1]}"' if piece[0] == "'" and '"' not in piece else piece)
            continue
        text = re.sub(r'\s*([(),>+~])\s*', r'\1', re.sub(r'\s+', ' ', piece))
        text = re.sub(r'(?<!:):(before|after)\b', r'::\1', text, flags=re.I)
        chars = []
        for char in text:
            if char == ' ' and depth:
                continue
            depth += (char == '[') - (char == ']')
            chars.append(char)
        out.append(''.join(chars).replace(',', ', '))
    return ''.join(out).strip()


def split_selectors(text):
    """A selector list split on its top-level commas: none inside parentheses, brackets or quotes, and none escaped."""
    parts, depth, quote, start = [], 0, None, 0
    escaped = False
    for index, char in enumerate(text):
        if escaped:
            escaped = False
        elif char == '\\':
            escaped = True
        elif quote:
            quote = None if char == quote else quote
        elif char in '"\'':
            quote = char
        elif char in '([':
            depth += 1
        elif char in ')]':
            depth = max(0, depth - 1)
        elif char == ',' and depth == 0:
            parts.append(text[start:index].strip())
            start = index + 1
    parts.append(text[start:].strip())
    return parts


def control_paint(css, name):
    """Direct selectors and nested & states. Only declarations applying to the control itself count."""
    # Keep strings intact so braces, commas or semicolons in generated content don't start a rule.
    stack = [('',)]
    found = set()
    parts = []
    for token in CSS_TOKENS.findall(css):
        if token.startswith('/*'):
            continue
        if token not in ('{', '}', ';'):
            parts.append(token)
            continue
        text = ''.join(parts).strip()
        parts.clear()
        if token == '{':
            parents = stack[-1]
            if text.startswith('@'):
                stack.append(parents)
                continue
            selectors = split_selectors(text)
            stack.append(tuple((s.replace('&', parent) if '&' in s else f'{parent} {s}').strip()
                               for s in selectors for parent in parents))
            continue
        prop, colon, _ = text.partition(':')
        prop = prop.strip()
        if colon:
            for selector in stack[-1]:
                # Normalized so that rewrapping a selector, or reformatting or retokening the value of paint
                # that is already there, is not reported as new paint.
                selector = normalize_selector(selector)
                match = CONTROL_SELECTOR.fullmatch(selector)
                if match and match['name'] == name and (PAINT.fullmatch(prop) or
                                                        (match['pseudo'] and prop.lower() == 'content')):
                    found.add((selector, prop.lower()))
        if token == '}' and len(stack) > 1:
            stack.pop()
    return found


def bound_scripts(modules, ref=None):
    """Scripts in the control surfaces that name one of these modules, in the working tree or at ref."""
    if not modules:
        return set()
    patterns = [arg for name in sorted(modules) for arg in ('-e', name)]
    where = (ref,) if ref else ('--cached',) if ref == '' else ('--untracked',)
    try:
        files = git('grep', '-lzF', *patterns, *where, '--', *CONTROL_SURFACES)
    except subprocess.CalledProcessError as error:
        if error.returncode != 1:
            raise
        files = ''
    found = {p.removeprefix(f'{ref}:') if ref else p for p in files.split('\0')}
    return {p for p in found if p.endswith(COMPONENT_EXTENSIONS) and not p.startswith(IN_WORLD_SHOP)}


def paint_families(css, names):
    """(class, pseudo-element, state, property family) of each bound class's paint.

    A family rather than the exact property, and a state without its :not() guards, so splitting a shorthand into
    longhands, retokening it or narrowing :hover to :hover:not([data-disabled]) is not new paint."""
    return {paint_family(name, selector, prop) for name in names for selector, prop in control_paint(css, name)}


def paint_family(name, selector, prop):
    pseudo = selector.rpartition('::')[2] if selector.endswith(('::before', '::after')) else ''
    suffix = re.sub(r':not\((?:[^()]|\([^()]*\))*\)', '', selector[len(name) + 1:].removesuffix(f'::{pseudo}'))
    state = frozenset(':focus' if token.startswith(':focus') else token
                      for token in re.findall(r':[\w-]+|\.[\w-]+|\[[^\]]+\]', suffix)
                      if token not in (':is', ':where'))
    plain = re.sub(r'^-[a-z]+-', '', prop.lower())
    family = plain if plain.startswith('--') else 'box-shadow' if plain.startswith('box-') else plain.split('-')[0]
    return name, pseudo, state, family


def module_renames(staged, base):
    """Head path to base path of each CSS Module renamed or moved since base."""
    fields = git('diff', *(('--cached',) if staged else ()), '--no-color', '--name-status', '-z', '-M',
                 '--diff-filter=R', '--end-of-options', base, '--').split('\0')
    return {fields[i + 2]: fields[i + 1] for i in range(0, len(fields) - 2, 3)
            if fields[i].startswith('R') and fields[i + 2].endswith('.module.css')}


def control_override_issues(changed, untracked, current, previous, staged, base='HEAD'):
    """Compare both ends of a binding so changing only the JSX or only the CSS runs the guard.

    The base side is every binding of the module at base, through a rename of the module, so moving a binding or
    its stylesheet adds no paint. A renamed class keeps its paint only when the old class no longer carries it."""
    scripts = {p for p in changed if p.startswith(CONTROL_SURFACES) and p.endswith(COMPONENT_EXTENSIONS)}
    scripts.update(bound_scripts({posixpath.basename(p) for p in changed if p.endswith('.module.css')},
                                 '' if staged else None))
    scripts = {p for p in scripts if not p.startswith(IN_WORLD_SHOP)}
    bindings = {}
    for script in sorted(scripts):
        for module, name in shared_control_classes(script, current(script)):
            bindings.setdefault(module, {}).setdefault(name, script)
    if not bindings:
        return []
    names_now = {module: set(names) for module, names in bindings.items()}
    renames = module_renames(staged, base)
    origin = {module: renames.get(module, module) for module in bindings}
    basenames = {posixpath.basename(m) for m in bindings} | {posixpath.basename(m) for m in origin.values()}
    for script in sorted(bound_scripts(basenames, '' if staged else None) - scripts):
        for module, name in shared_control_classes(script, current(script)):
            if module in names_now:
                names_now[module].add(name)
                bindings[module].setdefault(name, script)
    names_then = {}
    for script in sorted(bound_scripts(basenames, base)):
        if script in untracked:
            continue
        for module, name in shared_control_classes(script, previous(script)):
            names_then.setdefault(module, set()).add(name)
    issues = []
    for module in sorted(bindings):
        try:
            css = current(module)
        except (OSError, subprocess.CalledProcessError):
            continue
        old_names = names_then.get(origin[module], set())
        before = paint_families(previous(origin[module]), old_names)
        # Paint a base class no longer carries can follow it to a class this change binds, in the same state.
        released = {key[1:] for key in before - paint_families(css, old_names)}
        for name in sorted(names_now[module]):
            for selector, prop in sorted(control_paint(css, name)):
                key = paint_family(name, selector, prop)
                if key in before or (name not in old_names and key[1:] in released):
                    continue
                issues.append(f'{module}: {selector} sets {prop} on a shared control in {bindings[module][name]}; '
                              'use its appearance or state variant')
    return issues


def check(base='HEAD', staged=False):
    """List violations in changes from base to the working tree, or to the index when staged."""
    base = resolve_base(base)
    if staged:
        diff = ('diff', '--cached')
        tracked = names(('ls-files',))
        untracked = set()
    else:
        diff = ('diff',)
        tracked = names(('ls-files',), '-co', '--exclude-standard')
        untracked = names(('ls-files',), '--others', '--exclude-standard')

    def current(name):
        if staged:
            return git('show', f':{name}')
        return (ROOT / name).read_text(encoding='utf-8', errors='replace')

    def previous(name):
        try:
            return git('show', f'{base}:{name}')
        except subprocess.CalledProcessError:
            return ''

    def existing(read, name):
        try:
            return read(name)
        except (OSError, subprocess.CalledProcessError):
            return None

    def at_base(name):
        return git('show', f'{base}:{name}')

    changed = names(diff, '--name-only', '--diff-filter=ACMR', '--end-of-options', base, '--') | untracked
    added = new_files(diff, base) | untracked
    exempt, issues = imported_paths(existing(at_base, IMPORTED), existing(current, IMPORTED))
    issues.extend(control_override_issues(changed, untracked, current, previous, staged, base))
    imported = exempt & added
    for name in sorted(added - imported):
        if is_ui_source(name) and is_component_stylesheet(name, tracked):
            issues.append(f'{name}: new component styles must use .module.css')
    for name in sorted(changed - imported):
        if not is_ui_source(name) or not name.endswith(SCRIPT_EXTENSIONS):
            continue
        if name in untracked:
            new_imports = forbidden_imports(current(name))
        else:
            text = '\n'.join(added_lines(git(*diff, '--no-ext-diff', '--no-color', '--unified=0',
                                              '--end-of-options', base, '--', name)))
            if not mentions_css_in_js(text):
                continue
            new_imports = forbidden_imports(current(name))
            for existing in forbidden_imports(previous(name)):
                if existing in new_imports:
                    new_imports.remove(existing)
        if new_imports:
            issues.append(f'{name}: new CSS-in-JS imports are not allowed')
    return issues


SHARED_IMPORT_ROOTS = ('apps/', 'library/', 'tooling/')
SHARED_IMPORT_EXTENSIONS = SCRIPT_EXTENSIONS + ('.mts', '.cts')
SHOP_PREVIEW_ENTRY = '@dcl/one-ui/apps/shop/preview'
SHARED_UI_DEEP = re.compile(r'^@dcl/one-ui/(?!apps/(?:shop|hud)/)(?!\S*\.css(?:\?\S*)?$)[\w.-]\S*$')
# Preserve the isolated lazy chunk and mock the exact module that LivePromo loads.
LAZY_ANIMATED_BACKGROUND = '@dcl/one-ui/components/AnimatedBackground/AnimatedBackground'
SHARED_IMPORT_KEPT = frozenset(
    (f'apps/sites/src/features/shop/discovery/components/{name}', LAZY_ANIMATED_BACKGROUND)
    for name in ('LivePromo.tsx', 'LivePromo.test.tsx')
) | {
    ('apps/sites/src/features/shop/detail/components/ItemPreview.tsx', SHOP_PREVIEW_ENTRY),
    ('apps/sites/src/features/shop/detail/components/AvatarStage.tsx', SHOP_PREVIEW_ENTRY),
    ('apps/sites/src/features/shop/detail/components/AvatarStage.test.tsx', SHOP_PREVIEW_ENTRY),
    # the item page's loading overlay, drawn as the page draws it (PreviewPending.browser.test.ts)
    ('apps/sites/src/features/shop/detail/components/previewPending.browser.tsx', SHOP_PREVIEW_ENTRY),
    ('apps/sites/src/features/shop/discovery/components/LivePromo.tsx', SHOP_PREVIEW_ENTRY),
    ('apps/sites/src/features/shop/names/NamesLiveAvatar.tsx', SHOP_PREVIEW_ENTRY),
    ('apps/creator-hub/packages/inspector/src/components/ui/Tooltip.ts',
     '@dcl/one-ui/components/Tooltip/Tooltip'),
}


# library/ui files apps/ may import by relative path: Node-only build, capture and Figma review tooling, not UI, which
# the entry does not export (library/ui/package.json, "Node-only Figma tooling in figma/").
SHARED_RELATIVE_TOOLING = frozenset({
    'library/ui/vite-assets.ts',  # build-time asset pruning for hosts of the shared entry
    'library/ui/figma/review/scripts/capture-browser.mjs',  # the headless browser launcher of the capture tests
})
# The screen capture runner, its options and the flows it walks: imported by relative path only by the Sites capture
# tooling, which drives the runner with a target of its own. Not captures/capture.ts: that is library/ui's target, built
# with library/ui's tooling.
CAPTURE_TOOLING = frozenset({
    'library/ui/captures/runner.ts',
    'library/ui/captures/options.ts',
    'library/ui/captures/flow.ts',
})
CAPTURE_TOOLING_ROOT = 'apps/sites/src/captures/'
STYLESHEET_SPECIFIER = re.compile(r'\.css(?:\?\S*)?$')


def module_specifiers(text):
    """The string literals in source text that name a module: import/export ... from, side-effect import, import(),
    require() and vi.mock()/vi.doMock(). Comments are dropped and other strings (a path for fs, a test fixture) are
    not specifiers."""
    items = tokens(text)
    found = []
    for index, (kind, value) in enumerate(items):
        if kind != 'string':
            continue
        before = [item[1] for item in items[max(0, index - 4):index]]
        if before[-1:] in (['from'], ['import']):
            found.append(value)
        elif before[-1:] == ['('] and (before[-2:-1] in (['import'], ['require'])
                                       or before[-4:-1] in (['vi', '.', 'mock'], ['vi', '.', 'doMock'])):
            found.append(value)
    return found


def relative_shared_imports(name, text):
    """The relative specifiers in a file's source that reach into library/ui for a module other than a stylesheet or
    the listed tooling (the capture runner's files only from the Sites capture tooling)."""
    found = []
    for specifier in module_specifiers(text):
        if not specifier.startswith(('./', '../')) or STYLESHEET_SPECIFIER.search(specifier):
            continue
        target = posixpath.normpath(posixpath.join(posixpath.dirname(name), specifier.split('?')[0]))
        if not (target == 'library/ui' or target.startswith('library/ui/')) or target in SHARED_RELATIVE_TOOLING:
            continue
        if target in CAPTURE_TOOLING and name.startswith(CAPTURE_TOOLING_ROOT):
            continue
        found.append(specifier)
    return found


def deep_shared_imports(text):
    """The @dcl/one-ui/<path> specifiers in source text that name shared code, comments excluded."""
    return [value for kind, value in tokens(text) if kind == 'string' and
            (value == SHOP_PREVIEW_ENTRY or value.startswith(SHOP_PREVIEW_ENTRY + '/') or SHARED_UI_DEEP.match(value))]


def shared_import_issues(paths, read):
    """One issue per file in scope that imports shared UI by path instead of from @dcl/one-ui."""
    issues = []
    for name in sorted(paths):
        if (not name.startswith(SHARED_IMPORT_ROOTS) or name.startswith('library/ui/')
                or not name.endswith(SHARED_IMPORT_EXTENSIONS)):
            continue
        text = read(name)
        if name.startswith('apps/') and 'library/ui' in text:
            for specifier in relative_shared_imports(name, text):
                issues.append(f"{name}: import {specifier!r} from '@dcl/one-ui' instead")
        if '@dcl/one-ui/' not in text:
            continue
        for specifier in deep_shared_imports(text):
            if (name, specifier) in SHARED_IMPORT_KEPT:
                continue
            if specifier.startswith(SHOP_PREVIEW_ENTRY + '/'):
                issues.append(f'{name}: {specifier!r} is private to the Shop web preview')
            elif specifier == SHOP_PREVIEW_ENTRY:
                issues.append(f'{name}: {specifier!r} is restricted to the listed Shop web preview adapters')
            else:
                issues.append(f"{name}: import {specifier!r} from '@dcl/one-ui' instead")
    return issues


TOKENS_CSS = ROOT / 'library' / 'ui' / 'foundations' / 'spacing' / 'spacing.css'
SKIPPED_DIRECTORIES = {'node_modules', 'build', 'dist', '.react-router'}
# The CSS named colours, less the keywords that are not a literal value (transparent, currentColor, inherit).
NAMED_COLOURS = frozenset("""
aliceblue antiquewhite aqua aquamarine azure beige bisque black blanchedalmond blue blueviolet brown burlywood
cadetblue chartreuse chocolate coral cornflowerblue cornsilk crimson cyan darkblue darkcyan darkgoldenrod darkgray
darkgreen darkgrey darkkhaki darkmagenta darkolivegreen darkorange darkorchid darkred darksalmon darkseagreen
darkslateblue darkslategray darkslategrey darkturquoise darkviolet deeppink deepskyblue dimgray dimgrey dodgerblue
firebrick floralwhite forestgreen fuchsia gainsboro ghostwhite gold goldenrod gray green greenyellow grey honeydew
hotpink indianred indigo ivory khaki lavender lavenderblush lawngreen lemonchiffon lightblue lightcoral lightcyan
lightgoldenrodyellow lightgray lightgreen lightgrey lightpink lightsalmon lightseagreen lightskyblue lightslategray
lightslategrey lightsteelblue lightyellow lime limegreen linen magenta maroon mediumaquamarine mediumblue
mediumorchid mediumpurple mediumseagreen mediumslateblue mediumspringgreen mediumturquoise mediumvioletred
midnightblue mintcream mistyrose moccasin navajowhite navy oldlace olive olivedrab orange orangered orchid
palegoldenrod palegreen paleturquoise palevioletred papayawhip peachpuff peru pink plum powderblue purple
rebeccapurple red rosybrown royalblue saddlebrown salmon sandybrown seagreen seashell sienna silver skyblue
slateblue slategray slategrey snow springgreen steelblue tan teal thistle tomato turquoise violet wheat white
whitesmoke yellow yellowgreen
""".split())
CSS_COMMENT = re.compile(r'/\*.*?\*/', re.S)
# A declaration: a property (custom properties included) and its value, up to the next ; { or }.
DECLARATION = re.compile(r'(?<![\w-])((?:--)?[\w-]+)\s*:\s*([^;{}]*)')
QUOTED_OR_URL = re.compile(r'url\([^)]*\)|"(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\])*\'')
VAR_NAME = re.compile(r'var\(\s*--[\w-]+')
HEX_COLOUR = re.compile(r'#[0-9a-fA-F]{3,8}\b')
FUNCTION_COLOUR = re.compile(r'\b(?:rgba?|hsla?)\(')
WORD = re.compile(r'[A-Za-z]+')
PX_LENGTH = re.compile(r'(?<![\w.-])(\d+(?:\.\d+)?)px\b')
TOKEN_USE = re.compile(r'var\(\s*--dcl-')
TOKEN_LENGTH = re.compile(r'--dcl-(?:space|radius)-[\w-]+:\s*(\d+(?:\.\d+)?)px')
COLUMNS = ('colours', 'lengths', 'fonts', 'tokens', 'drift')
HEADINGS = ('colour literals', 'token px', 'font-family', 'var(--dcl-', 'no token')


def token_lengths(css=None):
    """The px values of the --dcl-space-* and --dcl-radius-* tokens, read from the foundations' spacing.css."""
    text = TOKENS_CSS.read_text(encoding='utf-8') if css is None else css
    return {float(value) for value in TOKEN_LENGTH.findall(text)}


def colour_literals(value):
    """Count the raw colours in a declaration value: hex, rgb()/hsl() calls and named colours."""
    value = VAR_NAME.sub('var(', QUOTED_OR_URL.sub(' ', value))
    named = sum(1 for word in WORD.findall(value) if word.lower() in NAMED_COLOURS)
    return len(HEX_COLOUR.findall(value)) + len(FUNCTION_COLOUR.findall(value)) + named


def stylesheet_report(text, lengths):
    """Per-stylesheet counts: colour literals, token-equal px lengths, font-family declarations, token uses, drift comments."""
    body = CSS_COMMENT.sub(' ', text)
    counts = {'colours': 0, 'lengths': 0, 'fonts': 0, 'tokens': len(TOKEN_USE.findall(body)),
              'drift': sum(1 for comment in CSS_COMMENT.findall(text) if 'no token' in comment.lower())}
    for prop, value in DECLARATION.findall(body):
        if prop == 'font-family':
            counts['fonts'] += 1
        counts['colours'] += colour_literals(value)
        counts['lengths'] += sum(1 for px in PX_LENGTH.findall(QUOTED_OR_URL.sub(' ', value)) if float(px) in lengths)
    return counts


def stylesheets(paths):
    """Every .css file under the given files and directories, in path order, skipping build output."""
    result = set()
    for given in paths:
        path = ROOT / given
        if path.is_file():
            if path.suffix == '.css':
                result.add(path)
            continue
        for file in path.rglob('*.css'):
            if not SKIPPED_DIRECTORIES.intersection(file.relative_to(path).parts):
                result.add(file)
    return sorted(result)


def relative(path):
    try:
        return path.relative_to(ROOT).as_posix()
    except ValueError:
        return path.as_posix()


def tokens_report(paths, lengths=None):
    """The --tokens report as lines: one per stylesheet, then the totals."""
    lengths = token_lengths() if lengths is None else lengths
    rows = [(relative(file), stylesheet_report(file.read_text(encoding='utf-8', errors='replace'), lengths))
            for file in stylesheets(paths)]
    rows.append((f'total ({len(rows)} files)', {column: sum(counts[column] for _, counts in rows) for column in COLUMNS}))
    width = max(len(name) for name, _ in rows)
    lines = [' '.join([' ' * width] + [heading.rjust(15) for heading in HEADINGS]).rstrip()]
    for name, counts in rows:
        lines.append(' '.join([name.ljust(width)] + [str(counts[column]).rjust(15) for column in COLUMNS]))
    return lines


FLOOR_FILE = ROOT / 'tooling' / 'ui-token-floor.json'
PRIMITIVES_CSS = ROOT / 'library' / 'ui' / 'apps' / 'sites' / 'primitives.css'
# The parity pages, their chrome and the shared components: surfaces that have moved onto library/ui.
FLOOR_PATHS = ('apps/sites/src/features', 'apps/sites/src/pages', 'library/ui/components', 'library/ui/apps/sites/profile',
               'library/ui/apps/sites/CopyAddress.module.css', 'library/ui/apps/sites/cast',
               'library/ui/apps/sites/social', 'library/ui/apps/sites/invite', 'library/ui/apps/sites/create')
PROPERTY_DEFINITION = re.compile(r'(?<![\w-])(--[\w-]+)\s*:')
VAR_USE = re.compile(r'var\(\s*(--[\w-]+)')


def primitive_names(css=None):
    """The custom properties library/ui/apps/sites/primitives.css defines."""
    text = PRIMITIVES_CSS.read_text(encoding='utf-8') if css is None else css
    return set(PROPERTY_DEFINITION.findall(CSS_COMMENT.sub(' ', text)))


def floor_counts(text, primitives):
    """A stylesheet's var(--dcl- uses and its var() uses of a primitives property."""
    body = CSS_COMMENT.sub(' ', text)
    return {'tokens': len(TOKEN_USE.findall(body)),
            'primitives': sum(1 for name in VAR_USE.findall(body) if name in primitives)}


def current_floor(primitives=None):
    primitives = primitive_names() if primitives is None else primitives
    return {relative(file): floor_counts(file.read_text(encoding='utf-8', errors='replace'), primitives)
            for file in stylesheets(FLOOR_PATHS)}


def recorded_floor(current):
    """The floor to write: every stylesheet that uses a token or a primitives property."""
    return {name: counts for name, counts in current.items() if any(counts.values())}


def floor_issues(floor, current):
    """Each stylesheet whose token uses fell below, or whose primitives uses rose above, its floor,
    and each floor entry whose stylesheet is gone."""
    issues = [f'{name}: the floor records a stylesheet that is not there; run --write-token-floor'
              for name in sorted(floor.keys() - current.keys())]
    for name, counts in sorted(current.items()):
        recorded = floor.get(name, {'tokens': 0, 'primitives': 0})
        if counts['tokens'] < recorded['tokens']:
            issues.append(f"{name}: {counts['tokens']} var(--dcl- uses, the floor is {recorded['tokens']}")
        if counts['primitives'] > recorded['primitives']:
            issues.append(f"{name}: {counts['primitives']} uses of primitives.css properties, "
                          f"the ceiling is {recorded['primitives']}")
    return issues


KIT_FILE = 'tooling/ui-kit-ceiling.json'
# App-owned component kits that library/ui/components replaces, and whose consumers can already import
# @dcl/one-ui. The Creator Hub atoms, the Explorer HUD's kit and the inspector's join when the surfaces that
# build from them can (docs/adr/2026-11-24-library-ui-single-source.md).
KIT_PATHS = ('library/ui/apps/sites/shared',)
KIT_TEST = re.compile(r'\.(?:test|spec|stories)\.[jt]sx$')


def kit_counts(files, paths=KIT_PATHS):
    """The number of component files (.tsx and .jsx, tests and stories aside) among the given paths under each kit."""
    components = [name for name in files if name.endswith(COMPONENT_EXTENSIONS) and not KIT_TEST.search(name)]
    return {kit: sum(1 for name in components if name.startswith(kit + '/')) for kit in paths}


def tracked_kit_files(paths=KIT_PATHS):
    """The tracked files under the kits that are in the working tree, so the count is what CI sees."""
    return sorted(name for name in names(('ls-files',), '--', *paths) if (ROOT / name).is_file())


def read_ceiling(text):
    """A recorded ceiling (KIT_FILE or CONTROL_FILE), or ValueError when it is not an object of whole, non-negative
    counts."""
    ceiling = json.loads(text)
    if not isinstance(ceiling, dict) or not all(
            type(count) is int and count >= 0 for count in ceiling.values()):
        raise ValueError('expected an object that maps each path to a whole number')
    return ceiling


def base_ceiling(base, file):
    """The ceiling the base revision records in `file`, or None when it records none."""
    try:
        text = git('show', f'{base}:{file}')
    except subprocess.CalledProcessError:
        return None
    return read_ceiling(text)


def kit_issues(ceiling, current):
    """Each kit that grew above its ceiling and each ceiling entry that names no kit. A kit below its
    ceiling passes: two changes that each remove a component from one kit record the same lower ceiling,
    and the tree they leave together is below it."""
    issues = [f'{name}: the ceiling records a kit that is not in KIT_PATHS; run --write-kit-ceiling'
              for name in sorted(ceiling.keys() - current.keys())]
    for name, count in sorted(current.items()):
        recorded = ceiling.get(name, 0)
        if count > recorded:
            issues.append(f'{name}: {count} component files, the ceiling is {recorded}; '
                          'add shared components to library/ui/components instead')
    return issues


def raised_ceilings(limits, values):
    """Each path whose value is above the limit recorded for it. A path without a limit is new and passes."""
    return [f'{name}: {value} is above the recorded ceiling of {limits[name]}; a ceiling is never raised'
            for name, value in sorted(values.items()) if name in limits and value > limits[name]]


def base_kit_counts(base, paths=KIT_PATHS):
    """The component files each kit holds at the base revision."""
    return kit_counts(git('ls-tree', '-r', '--name-only', '-z', base, '--', *paths).split('\0'), paths)


def write_ceiling(file, recorded, earlier, values):
    """Record `values` in `file` unless one is above its limit, the lower of the recorded and the base revision's
    ceiling, so a writer raises neither. The issues that refused it, or none."""
    limits = dict(earlier)
    for name, count in (recorded or {}).items():
        limits[name] = min(count, limits.get(name, count))
    issues = raised_ceilings(limits, values)
    if not issues:
        file.write_text(json.dumps(values, indent=2, sort_keys=True) + '\n', encoding='utf-8')
    return issues


def grown_kits(earlier, before, current):
    """Each kit the base revision already capped that now holds more component files than it did there,
    so a kit cannot grow back into the room a removal left under its ceiling."""
    return [f'{name}: {count} component files, the base revision has {before[name]}; a kit only shrinks'
            for name, count in sorted(current.items()) if name in earlier and count > before.get(name, count)]


def kit_ceiling(base, write=False):
    """The issues of the kit ceiling check against the working tree and the base revision. With `write`,
    record the current counts instead when none of them is above the recorded or the base ceiling."""
    file = ROOT / KIT_FILE
    recorded = read_ceiling(file.read_text(encoding='utf-8')) if file.exists() else None
    earlier = base_ceiling(base, KIT_FILE) or {}
    current = kit_counts(tracked_kit_files())
    if write:
        return write_ceiling(file, recorded, earlier, current)
    if recorded is None:
        raise ValueError(f'{KIT_FILE} is missing')
    # A kit above its ceiling is reported once, by kit_issues.
    within = {name: count for name, count in current.items() if count <= recorded.get(name, 0)}
    grown = grown_kits(earlier, base_kit_counts(base), within) if earlier else []
    return kit_issues(recorded, current) + raised_ceilings(earlier, recorded) + grown


CONTROL_FILE = 'tooling/ui-control-ceiling.json'
# App code that builds its controls from @dcl/one-ui and still holds raw ones it is moving off
# (docs/adr/2026-11-24-library-ui-single-source.md). Each path's total may only go down.
CONTROL_PATHS = ('apps/sites/src/features/shop',)
CONTROL_TEST = re.compile(r'\.(?:test|spec|stories|browser)\.[jt]sx$')
# A raw form element: JSX names the tag right after `<`, so a comparison such as `i < input.length` is not one.
RAW_CONTROL = re.compile(r'<(?:button|input|select|textarea)(?=[\s/>])')
# A hand-built ARIA widget: a role a @dcl/one-ui component provides, such as Button, InputWebCreatorTools, WebTextarea,
# SearchBar, Modal, Tabs, Switch, Dropdown (a selection), Radio, Checkbox, Tooltip or Slider. A menu role may have no
# one replacement. Live regions and landmarks (status, alert, group, region) are not widgets.
WIDGET_ROLE = re.compile(
    r'(?<![\w-])role\s*=\s*\{?\s*([\'"`])(?:alertdialog|button|checkbox|combobox|dialog|listbox|menu|menuitem|'
    r'menuitemcheckbox|menuitemradio|option|radio|radiogroup|searchbox|slider|switch|tab|tablist|tabpanel|textbox|'
    r'tooltip)\1')


# The control count's comment stripper, apart from TOKEN, which the import checks read. A comment opens only at the start
# of a line or after whitespace, a bracket, `;`, `,` or `=`, so the `//` or `/*` inside a regex literal after other
# characters (`/^https:\/\//`, `/\/*$/`) or in JSX text (a URL) stays code. A single quote opens a string only where no
# word ends, so an apostrophe in JSX text (`Don't`) cannot pair with a later one and keep a real comment between them as
# text. The limits are in the module's docstring: a comment right after an operator or a keyword stays code too, a
# `/*` right after a bracket in a regex literal (`/[/*]/`) still opens one, and an unmatched backtick there or in JSX
# text opens a template literal that can hide the controls after it.
CONTROL_TOKEN = re.compile(
    r"(?P<comment>(?:^|(?<=[\s{}()\[\];,=]))(?://[^\n]*|/\*.*?(?:\*/|\Z)))"
    r"|(?P<string>(?<![\w$])'(?:\\.|[^'\\\n])*'|\"(?:\\.|[^\"\\\n])*\"|`(?:\\.|[^`\\])*`)"
    r"|(?P<other>[\w$]+|.)",
    re.S | re.M,
)


def without_comments(text):
    """The source with its comments blanked and its string literals kept, as the control count reads it."""
    return CONTROL_TOKEN.sub(lambda match: ' ' if match.lastgroup == 'comment' else match.group(), text)


def control_count(text):
    """The raw form elements and hand-built ARIA widgets in a component's source."""
    body = without_comments(text)
    return len(RAW_CONTROL.findall(body)) + len(WIDGET_ROLE.findall(body))


def control_path(name, paths=CONTROL_PATHS):
    """The control path a component file counts under, or None for a file outside them, a test or a non-component."""
    if not name.endswith(COMPONENT_EXTENSIONS) or CONTROL_TEST.search(name):
        return None
    return next((path for path in paths if name.startswith(path + '/')), None)


def control_file_counts(sources, paths=CONTROL_PATHS):
    """The raw controls of each component file under the paths, from a mapping of file names to their source."""
    return {name: control_count(text) for name, text in sources.items() if control_path(name, paths)}


def control_totals(file_counts, paths=CONTROL_PATHS):
    """The raw controls under each path."""
    totals = dict.fromkeys(paths, 0)
    for name, count in file_counts.items():
        totals[control_path(name, paths)] += count
    return totals


def tracked_control_sources(paths=CONTROL_PATHS):
    """The tracked component files under the paths that are in the working tree, so the count is what CI sees."""
    files = sorted(name for name in names(('ls-files',), '--', *paths)
                   if control_path(name, paths) and (ROOT / name).is_file())
    return {name: (ROOT / name).read_text(encoding='utf-8', errors='replace') for name in files}


def base_control_sources(base, paths=CONTROL_PATHS):
    """The component files under the paths at the base revision, read in one `git cat-file --batch` by object id, so
    a file's name never reaches the batch's line protocol. A blob the batch does not answer is an error."""
    blobs = {}
    for entry in git('ls-tree', '-r', '-z', base, '--', *paths).split('\0'):
        if not entry:
            continue
        meta, name = entry.split('\t', 1)
        _, kind, oid = meta.split()
        if kind == 'blob' and control_path(name, paths):
            blobs[name] = oid
    if not blobs:
        return {}
    oids = list(dict.fromkeys(blobs.values()))
    out = subprocess.run(['git', 'cat-file', '--batch'], cwd=ROOT, check=True, capture_output=True,
                         input=''.join(f'{oid}\n' for oid in oids).encode('ascii')).stdout
    texts = {}
    at = 0
    for oid in oids:
        def missing(detail):
            return ValueError(f'git cat-file did not return blob {oid} of {base}: {detail}')
        # Each record is `<oid> blob <size>\n`, the size's bytes, then `\n`.
        end = out.find(b'\n', at)
        if end < 0:
            raise missing(f'no line end after its header {out[at:at + 80]!r}')
        header = out[at:end].split()
        if len(header) != 3 or header[0] != oid.encode('ascii') or header[1] != b'blob' or not header[2].isdigit():
            raise missing(repr(out[at:end]))
        size = int(header[2])
        start, stop = end + 1, end + 1 + size
        if stop > len(out):
            raise missing(f'it declares {size} bytes and {len(out) - start} follow')
        if out[stop:stop + 1] != b'\n':
            raise missing(f'no line end after its {size} bytes')
        # Read as git() reads `git show` and read_text a working-tree file: UTF-8, with surrogateescape for bytes that
        # are not, and universal newlines, so a CRLF or a lone CR ends a line (and a line comment) in all three.
        texts[oid] = out[start:stop].decode('utf-8', errors='surrogateescape').replace('\r\n', '\n').replace('\r', '\n')
        at = stop + 1
    return {name: texts[oid] for name, oid in blobs.items()}


def gained_controls(path, before, current, paths=CONTROL_PATHS):
    """The files under a path that hold more raw controls than at the base revision, as a message suffix."""
    gained = [f'{name}: {count}, the base revision {before.get(name, 0)}'
              for name, count in sorted(current.items())
              if control_path(name, paths) == path and count > before.get(name, 0)]
    return f" ({'; '.join(gained)})" if gained else ''


def control_issues(ceiling, totals, before, current, paths=CONTROL_PATHS):
    """Each path whose raw controls rose above its ceiling and each ceiling entry that names no control path.
    A path below its ceiling passes, as a kit does (kit_issues)."""
    issues = [f'{name}: the ceiling records a path that is not in CONTROL_PATHS; run --write-control-ceiling'
              for name in sorted(ceiling.keys() - totals.keys())]
    for name, count in sorted(totals.items()):
        recorded = ceiling.get(name, 0)
        if count > recorded:
            issues.append(f'{name}: {count} raw controls, the ceiling is {recorded}; build them from the '
                          f'@dcl/one-ui components instead{gained_controls(name, before, current, paths)}')
    return issues


def grown_controls(earlier, before, current, totals, paths=CONTROL_PATHS):
    """Each path the base revision already capped that now holds more raw controls than it did there, so a path
    cannot grow back into the room a removal left under its ceiling."""
    base_totals = control_totals(before, paths)
    return [f'{name}: {count} raw controls, the base revision has {base_totals[name]}; raw controls only go down'
            f'{gained_controls(name, before, current, paths)}'
            for name, count in sorted(totals.items()) if name in earlier and count > base_totals[name]]


def control_ceiling(base, write=False):
    """The issues of the control ceiling check against the working tree and the base revision. With `write`,
    record the current totals instead when none of them is above the recorded or the base ceiling."""
    file = ROOT / CONTROL_FILE
    recorded = read_ceiling(file.read_text(encoding='utf-8')) if file.exists() else None
    earlier = base_ceiling(base, CONTROL_FILE) or {}
    current = control_file_counts(tracked_control_sources())
    totals = control_totals(current)
    if write:
        return write_ceiling(file, recorded, earlier, totals)
    if recorded is None:
        raise ValueError(f'{CONTROL_FILE} is missing')
    before = control_file_counts(base_control_sources(base))
    # A path above its ceiling is reported once, by control_issues.
    within = {name: count for name, count in totals.items() if count <= recorded.get(name, 0)}
    grown = grown_controls(earlier, before, current, within) if earlier else []
    return control_issues(recorded, totals, before, current) + raised_ceilings(earlier, recorded) + grown


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--base', help='Compare changes with this Git revision (default: merge base with origin/main)')
    parser.add_argument('--staged', action='store_true', help='Check the index instead of the working tree')
    parser.add_argument('--tokens', nargs='+', metavar='PATH',
                        help='Report token coverage for the stylesheets under these paths instead of checking')
    parser.add_argument('--token-floor', action='store_true',
                        help='Check the token floor of the stylesheets under FLOOR_PATHS instead')
    parser.add_argument('--write-token-floor', action='store_true',
                        help='Record the current token counts as the floor')
    parser.add_argument('--shared-imports', action='store_true',
                        help='Check that shared UI is imported from @dcl/one-ui, not by path')
    parser.add_argument('--kit-ceiling', action='store_true',
                        help='Check that the component kits under KIT_PATHS have not grown')
    parser.add_argument('--write-kit-ceiling', action='store_true',
                        help='Record the current kit sizes as the ceiling')
    parser.add_argument('--control-ceiling', action='store_true',
                        help='Check that the raw controls under CONTROL_PATHS have not grown')
    parser.add_argument('--write-control-ceiling', action='store_true',
                        help='Record the current raw control totals as the ceiling')
    args = parser.parse_args()
    if args.write_control_ceiling or args.control_ceiling:
        try:
            base = resolve_base(args.base) if args.base else default_base()
            issues = control_ceiling(base, write=args.write_control_ceiling)
        except (OSError, ValueError, subprocess.CalledProcessError) as error:
            print(f'UI standards control ceiling could not run: {error}', file=sys.stderr)
            return 2
        if issues:
            print('\n'.join(issues), file=sys.stderr)
            return 1
        if args.control_ceiling:
            print(f"UI standards: control ceiling holds for {', '.join(CONTROL_PATHS)}")
        return 0
    if args.write_kit_ceiling or args.kit_ceiling:
        try:
            base = resolve_base(args.base) if args.base else default_base()
            issues = kit_ceiling(base, write=args.write_kit_ceiling)
        except (OSError, ValueError, subprocess.CalledProcessError) as error:
            print(f'UI standards kit ceiling could not run: {error}', file=sys.stderr)
            return 2
        if issues:
            print('\n'.join(issues), file=sys.stderr)
            return 1
        if args.kit_ceiling:
            print(f'UI standards: kit ceiling holds for {len(KIT_PATHS)} component kits')
        return 0
    if args.shared_imports:
        def read(name):
            return (ROOT / name).read_text(encoding='utf-8', errors='replace')
        tracked = names(('ls-files',), '--', *SHARED_IMPORT_ROOTS)
        issues = shared_import_issues({name for name in tracked if (ROOT / name).is_file()}, read)
        if issues:
            print('\n'.join(issues), file=sys.stderr)
            return 1
        print('UI standards: shared UI is imported from @dcl/one-ui')
        return 0
    if args.tokens:
        print('\n'.join(tokens_report(args.tokens)))
        return 0
    if args.write_token_floor:
        FLOOR_FILE.write_text(json.dumps(recorded_floor(current_floor()), indent=2, sort_keys=True) + '\n',
                              encoding='utf-8')
        return 0
    if args.token_floor:
        current = current_floor()
        issues = floor_issues(json.loads(FLOOR_FILE.read_text(encoding='utf-8')), current)
        if issues:
            print('\n'.join(issues), file=sys.stderr)
            return 1
        print(f'UI standards: token floor holds for {len(current)} stylesheets')
        return 0
    try:
        issues = check(args.base or default_base(), staged=args.staged)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        print(f'UI standards check could not run: {error}', file=sys.stderr)
        return 2
    if issues:
        print('\n'.join(issues), file=sys.stderr)
        return 1
    print('UI standards: checked changed files for CSS-in-JS imports, new component stylesheets and shared control paint')
    return 0


if __name__ == '__main__':
    sys.exit(main())

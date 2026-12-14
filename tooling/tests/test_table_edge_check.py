"""A module reaches another area's table only through an edge docs/table-edges.toml lists."""
import importlib.util
from pathlib import Path
import tempfile
import unittest

SPEC = importlib.util.spec_from_file_location('table_edge_check', Path(__file__).parents[1] / 'table-edge-check.py')
check = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(check)

SCHEMA = '''CREATE TABLE content.deployments (id bigint);
CREATE TABLE IF NOT EXISTS social.communities (id uuid);
CREATE UNLOGGED TABLE social.notifications (id uuid);
CREATE MATERIALIZED VIEW worlds.scene_counts AS SELECT 1;
'''
MANIFEST = '''[schemas]
content = "content"
social = "social"
worlds = "worlds"
[edges]
social = ["content.deployments"]
'''
CARGO = '[package]\nname = "x"\n'
LAYERS = '[layers]\ncontent = 6\nworlds = 9\nsocial = 10\n'
NO_REASON = ('docs/table-edges.toml: {} reaches tables, or runs in its writes the functions, of a module that is not '
             'below it in docs/module-layers.toml; invert it through a trait the lower module owns, or give its reason '
             'under [upward]')


def write(root, rel, text):
    path = root / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding='utf-8')


def tree(root, manifest=MANIFEST):
    write(root, 'schemas/00_all.sql', SCHEMA)
    write(root, 'docs/table-edges.toml', manifest)
    write(root, 'docs/module-layers.toml', LAYERS)
    for crate in ('content', 'social', 'worlds'):
        write(root, f'services/catalyst/{crate}/Cargo.toml', CARGO)
        write(root, f'services/catalyst/{crate}/src/lib.rs', '')
    write(root, 'services/catalyst/src/main.rs', '')
    write(root, 'services/catalyst/social/src/badges.rs',
          'fn f() { q("SELECT id FROM content.deployments WHERE id = $1"); q("SELECT 1 FROM social.communities"); }\n')


def messages(root, layers=True):
    """The check's messages; without those of the layer rule when `layers` is unset."""
    return [line for line in check.problems(root)[0]
            if layers or ('[upward]' not in line and 'module-layers.toml' not in line)]


class TableEdgeTest(unittest.TestCase):
    def test_a_listed_edge_and_a_module_s_own_schema_pass(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            tree(root)
            self.assertEqual(messages(root), [])

    def test_an_unlisted_edge_names_its_place_and_owner(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            tree(root)
            write(root, 'services/catalyst/worlds/src/policy.rs',
                  'fn f() {\n    q(r#"\n        UPDATE social.notifications SET id = $1"#);\n}\n')
            write(root, 'services/catalyst/content/src/queries/counts.sql',
                  '-- social.communities in a comment\nSELECT * FROM worlds.scene_counts\n')
            self.assertEqual(messages(root, layers=False), [
                'services/catalyst/content/src/queries/counts.sql:2: content reaches worlds.scene_counts, owned by worlds; '
                "use its owner's interface or list the edge in docs/table-edges.toml",
                'services/catalyst/worlds/src/policy.rs:3: worlds reaches social.notifications, owned by social; '
                "use its owner's interface or list the edge in docs/table-edges.toml"])

    def test_a_listed_edge_the_code_lost_is_reported(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            tree(root)
            write(root, 'services/catalyst/social/src/badges.rs', '')
            self.assertEqual(messages(root), ['docs/table-edges.toml: social no longer reaches content.deployments; remove the edge'])

    def test_tests_comments_and_rust_expressions_are_no_edge(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            tree(root)
            write(root, 'services/catalyst/worlds/src/lib.rs', '''// reads social.communities
/* and social.notifications */
fn f(social: Social, content: Content) -> char {
    let _ = social.communities.len() + content.deployments.len();
    audit("social.communities.renamed");
    '"'
}
#[cfg(test)]
mod tests {
    fn seed() { q("INSERT INTO social.communities VALUES ($1)"); }
}
#[cfg(test)]
mod store_cases;
#[cfg(any(test, feature = "test-support"))]
pub mod support {
    pub fn seed() { q("INSERT INTO content.deployments VALUES ($1)"); }
}
''')
            write(root, 'services/catalyst/worlds/src/store_cases.rs', 'fn f() { q("DELETE FROM social.communities"); }\n')
            write(root, 'services/catalyst/worlds/src/core/tests/partial.rs', 'fn f() { q("DELETE FROM social.communities"); }\n')
            write(root, 'services/catalyst/worlds/src/index_tests.rs', 'fn f() { q("DELETE FROM social.communities"); }\n')
            write(root, 'services/catalyst/testing/Cargo.toml', CARGO)
            write(root, 'services/catalyst/testing/src/lib.rs', 'fn f() { q("DELETE FROM social.communities"); }\n')
            self.assertEqual(messages(root), [])

    def test_code_after_a_test_module_and_a_quote_in_a_char_still_count(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            tree(root)
            write(root, 'services/catalyst/worlds/src/lib.rs', '''#[cfg(test)]
mod tests {
    fn seed() { q("{}"); }
}
fn f<'a>(x: &'a str) -> (char, &'static str) { ('"', "SELECT 1 FROM social.communities") }
''')
            self.assertEqual([m.split(': ')[0] for m in messages(root, layers=False)], ['services/catalyst/worlds/src/lib.rs:5'])

    def test_a_spanning_file_is_left_out_and_must_exist(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            tree(root, MANIFEST + '[spanning]\n"services/catalyst/worlds/src/gc.rs" = "lists every table"\n')
            self.assertEqual(messages(root), ['docs/table-edges.toml: [spanning] services/catalyst/worlds/src/gc.rs does not exist'])
            write(root, 'services/catalyst/worlds/src/gc.rs', 'const T: &str = "social.communities";\n')
            self.assertEqual(messages(root), [])

    def test_a_schema_without_an_owner_and_an_owner_that_is_no_module_are_reported(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            tree(root, '[schemas]\ncontent = "content"\nsocial = "chat"\n[edges]\n')
            self.assertEqual(messages(root)[:2], [
                'docs/table-edges.toml: schema worlds has no owner in [schemas]',
                'docs/table-edges.toml: [schemas] social is owned by chat, which is no module'])

    def test_sql_spellings_of_a_table_are_all_seen(self):
        spellings = {
            'column_list.rs': 'fn f() { q("INSERT INTO social.communities(id) VALUES ($1)"); }\n',
            'column.rs': 'fn f() { q("UPDATE t SET x = 1 WHERE social.communities.id < $1"); }\n',
            'upper.rs': 'fn f() { q("SELECT 1 FROM SOCIAL.COMMUNITIES"); }\n',
            'quoted.rs': 'fn f() { q("SELECT 1 FROM \\"social\\".\\"communities\\""); }\n',
            'raw_quoted.rs': 'fn f() { q(r#"SELECT 1 FROM "social"."communities" c"#); }\n',
            'bytes.rs': 'fn f() { q(br#"SELECT 1 FROM social.communities"#); }\n',
            'cast.rs': 'fn f() { q("SELECT $1::uuid FROM social.communities"); }\n',
        }
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            tree(root)
            for name, text in spellings.items():
                write(root, f'services/catalyst/worlds/src/{name}', text)
                found = [m.split(': ')[0] for m in messages(root, layers=False)]
                self.assertEqual(found, [f'services/catalyst/worlds/src/{name}:1'], name)
                (root / f'services/catalyst/worlds/src/{name}').unlink()

    def test_what_is_no_table_is_no_edge(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            tree(root)
            write(root, 'services/catalyst/worlds/src/lib.rs', '''fn f() {
    audit("social.communities.renamed");
    q("SELECT social.communities_of($1), $1.social.communities, a::social.communities, social.community");
}
/* outer /* social.communities */ still a comment: social.notifications */
#[cfg(all(test, feature = "db"))]
mod db_cases {
    fn seed() { q("DELETE FROM social.communities"); }
}
''')
            write(root, 'services/catalyst/worlds/src/counts.sql',
                  '/* social.communities\n   in a block */\nSELECT 1 -- social.notifications\n')
            self.assertEqual(messages(root), [])

    def test_a_production_file_named_for_a_fixture_still_counts(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            tree(root)
            write(root, 'services/catalyst/worlds/src/fixture_loader.rs', 'fn f() { q("SELECT 1 FROM social.communities"); }\n')
            write(root, 'services/catalyst/worlds/src/fixtures/seed.rs', 'fn f() { q("DELETE FROM social.notifications"); }\n')
            self.assertEqual([m.split(': ')[0] for m in messages(root, layers=False)], ['services/catalyst/worlds/src/fixture_loader.rs:1'])

    def test_a_table_only_a_release_creates_is_a_table(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            tree(root)
            write(root, 'schemas/releases/voice.sql', 'CREATE TABLE IF NOT EXISTS social.voice_notices (id uuid);\n')
            write(root, 'services/catalyst/worlds/src/voice.rs', 'fn f() { q("SELECT 1 FROM social.voice_notices"); }\n')
            self.assertEqual([m.split(': ')[1].split(',')[0] for m in messages(root, layers=False)], ['worlds reaches social.voice_notices'])

    def test_a_schema_statement_reaches_for_the_module_that_owns_its_subject(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            tree(root)
            write(root, 'schemas/10_worlds.sql', """CREATE TABLE worlds.scenes (id text);
-- a comment naming social.communities
CREATE FUNCTION worlds.note() RETURNS trigger AS $$
BEGIN
    INSERT INTO social.notifications (id) VALUES (NEW.id); -- the `;` above ends no statement
    RETURN NULL;
END $$ LANGUAGE plpgsql;
CREATE INDEX scenes_id ON worlds.scenes (id) WHERE id <> 'content.deployments;';
CREATE VIEW social.deployed AS SELECT id FROM content.deployments;
""")
            self.assertEqual(messages(root, layers=False), [
                'schemas/10_worlds.sql:8: worlds reaches content.deployments, owned by content; '
                "use its owner's interface or list the edge in docs/table-edges.toml",
                'schemas/10_worlds.sql:5: worlds reaches social.notifications, owned by social; '
                "use its owner's interface or list the edge in docs/table-edges.toml"])

    def test_a_schema_statement_keeps_a_listed_edge(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            tree(root)
            write(root, 'services/catalyst/social/src/badges.rs', '')
            write(root, 'schemas/40_social.sql',
                  'CREATE FUNCTION social.seen() RETURNS bigint LANGUAGE sql AS '
                  "'SELECT max(id) FROM content.deployments';\n")
            self.assertEqual(messages(root), [])

    def test_a_trigger_running_another_module_s_function_must_be_listed(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            tree(root, MANIFEST + '[triggers]\n"content.deployments" = ["social.gone"]\n')
            write(root, 'schemas/40_social.sql', """CREATE TRIGGER own AFTER INSERT ON social.communities
    FOR EACH ROW EXECUTE FUNCTION social.note();
CREATE TRIGGER badge AFTER INSERT OR UPDATE ON content.deployments
    FOR EACH ROW EXECUTE FUNCTION social.note_deployment();
CREATE FUNCTION social.installs() RETURNS text LANGUAGE sql AS $$
    SELECT 'CREATE TRIGGER late BEFORE TRUNCATE ON worlds.scene_counts FOR EACH STATEMENT EXECUTE FUNCTION social.guard()'
$$;
""")
            self.assertEqual(messages(root, layers=False), [
                # The DDL a function installs a trigger from is also that function's SQL.
                'schemas/40_social.sql:6: social reaches worlds.scene_counts, owned by worlds; '
                "use its owner's interface or list the edge in docs/table-edges.toml",
                'schemas/40_social.sql:3: a trigger on content.deployments, owned by content, runs '
                'social.note_deployment, owned by social; list it under [triggers] in docs/table-edges.toml',
                'schemas/40_social.sql:6: a trigger on worlds.scene_counts, owned by worlds, runs '
                'social.guard, owned by social; list it under [triggers] in docs/table-edges.toml',
                'docs/table-edges.toml: no trigger on content.deployments runs social.gone any more; '
                'remove it from [triggers]'])

    def test_an_edge_against_the_layers_needs_a_reason(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            manifest = MANIFEST + 'worlds = ["social.communities"]\ncontent = ["social.communities"]\n'
            tree(root, manifest + '[upward]\n"worlds -> social" = "reads: membership"\n"social -> worlds" = "gone"\n')
            for crate in ('worlds', 'content'):
                write(root, f'services/catalyst/{crate}/src/policy.rs', 'fn f() { q("SELECT 1 FROM social.communities"); }\n')
            self.assertEqual(messages(root), [
                NO_REASON.format('content -> social'),
                'docs/table-edges.toml: [upward] social -> worlds is no edge against the layers any more; remove it'])

    def test_the_root_crate_is_above_every_module_and_a_module_needs_a_layer(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            tree(root, MANIFEST + 'root = ["social.communities"]\nbuilder = ["social.communities"]\n')
            write(root, 'services/catalyst/src/serve.rs', 'fn f() { q("SELECT 1 FROM social.communities"); }\n')
            write(root, 'services/catalyst/builder/Cargo.toml', CARGO)
            write(root, 'services/catalyst/builder/src/lib.rs', 'fn f() { q("SELECT 1 FROM social.communities"); }\n')
            self.assertEqual(messages(root), ['docs/module-layers.toml: builder has no layer'])

    def test_a_schema_without_an_owner_is_reported_beside_the_layer_rule(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            tree(root)
            write(root, 'schemas/50_newarea.sql', 'CREATE TABLE newarea.things (id bigint);\n')
            write(root, 'services/catalyst/worlds/src/things.rs', 'fn f() { q("SELECT 1 FROM newarea.things"); }\n')
            self.assertEqual(messages(root), ['docs/table-edges.toml: schema newarea has no owner in [schemas]'])

    def test_a_reason_is_text_and_its_key_is_a_pair(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            manifest = MANIFEST + 'worlds = ["social.communities"]\ncontent = ["social.communities"]\n'
            tree(root, manifest + '[upward]\n"worlds -> social" = " "\n"content  -> social" = "reads"\n')
            for crate in ('worlds', 'content'):
                write(root, f'services/catalyst/{crate}/src/policy.rs', 'fn f() { q("SELECT 1 FROM social.communities"); }\n')
            self.assertEqual(messages(root), [
                'docs/table-edges.toml: [upward] "content  -> social" is not written `module -> owner`',
                NO_REASON.format('content -> social'),
                'docs/table-edges.toml: [upward] worlds -> social has no reason'])

    def test_a_schema_function_and_a_trigger_go_against_the_layers_too(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            manifest = MANIFEST + 'content = ["social.communities"]\n[triggers]\n"worlds.scene_counts" = ["social.note"]\n'
            tree(root, manifest)
            write(root, 'schemas/40_social.sql', """CREATE FUNCTION content.members() RETURNS bigint LANGUAGE sql AS
    'SELECT count(*) FROM social.communities';
CREATE TRIGGER note AFTER INSERT ON worlds.scene_counts FOR EACH ROW EXECUTE FUNCTION social.note();
CREATE TRIGGER down AFTER INSERT ON social.communities FOR EACH ROW EXECUTE FUNCTION content.members();
""")
            self.assertEqual(messages(root), [
                'schemas/40_social.sql:4: a trigger on social.communities, owned by social, runs content.members, '
                'owned by content; list it under [triggers] in docs/table-edges.toml',
                NO_REASON.format('content -> social'),
                NO_REASON.format('worlds -> social')])

    def test_a_layer_named_with_a_hyphen_places_its_crate(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            tree(root, MANIFEST + 'land_authz = ["content.deployments"]\n')
            write(root, 'docs/module-layers.toml', LAYERS + 'land-authz = 7\n')
            write(root, 'services/catalyst/land-authz/Cargo.toml', CARGO)
            write(root, 'services/catalyst/land-authz/src/lib.rs', 'fn f() { q("SELECT 1 FROM content.deployments"); }\n')
            self.assertEqual(messages(root), [])


if __name__ == '__main__':
    unittest.main()

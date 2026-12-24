"""Every hand-kept list of the plugins must name exactly the workspace's plugins."""
import re
import tempfile
import unittest
from pathlib import Path

import pr_guard as g


def by_comma(body):
    return [entry.strip(" `") for entry in body.split(",")]


def first_column(rows):
    """The backticked names in the first column of a Markdown table's rows."""
    return [name for row in rows.splitlines() for name in re.findall(r"`([^`]+)`", row.split("|")[1])]


# Where the plugins are listed by hand: the file, a pattern whose group is the
# list, how to split it, and the entries it holds besides the plugins.
LISTS = [
    (".github/workflows/release.yml", r"^ +plugin: \[(.*)\]$", by_comma, []),
    (".github/ISSUE_TEMPLATE/bug_report.yml", r"^ +options: \[(.*)\]$", by_comma, []),
    (".github/ISSUE_TEMPLATE/feature_request.yml", r"^ +options: \[(.*)\]$", by_comma, ["new plugin"]),
    ("CONTRIBUTING.md", r"^  - a plugin: (.*)$", by_comma, []),
    ("RELEASING.md", r'^ +plugins="(.*)"$', str.split, []),
    ("README.md", r"^\| Plugin \| Purpose \|\n\|.*\n((?:\|.*\n)+)", first_column, []),
]


class PluginLists(unittest.TestCase):
    def test_every_list_names_the_workspace_plugins(self):
        for path, pattern, split, extra in LISTS:
            with self.subTest(path):
                found = re.findall(pattern, (g.ROOT / path).read_text(encoding="utf-8"), re.MULTILINE)
                self.assertEqual(len(found), 1, "expected exactly one plugin list")
                self.assertCountEqual(split(found[0]), g.PLUGINS + extra)

    def test_every_plugin_has_a_cli_test(self):
        # CI picks these files with `--test '*_cli'`, which says nothing about a missing one.
        for plugin in g.PLUGINS:
            with self.subTest(plugin):
                path = g.ROOT / plugin / "tests" / f"{plugin.replace('-', '_')}_cli.rs"
                self.assertTrue(path.is_file(), f"{path} is missing")


class PluginsIn(unittest.TestCase):
    def test_a_plugin_is_a_member_that_builds_a_component(self):
        manifests = {
            ".": '[workspace]\nmembers = ["zeta", "alpha", "both", "helper", "plain"]\n',
            "zeta": '[lib]\ncrate-type = ["cdylib"]\n',
            "alpha": '[lib]\ncrate-type = ["cdylib"]\n',
            "both": '[lib]\ncrate-type = ["cdylib", "rlib"]\n',
            "helper": '[lib]\nname = "helper"\n',
            "plain": '[package]\nname = "plain"\n',
            "not-a-member": '[lib]\ncrate-type = ["cdylib"]\n',
        }
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for folder, text in manifests.items():
                (root / folder).mkdir(exist_ok=True)
                (root / folder / "Cargo.toml").write_text(text, encoding="utf-8")
            self.assertEqual(g.plugins_in(root), ["alpha", "both", "zeta"])


if __name__ == "__main__":
    unittest.main()

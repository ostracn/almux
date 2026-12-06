import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
# type-enum of @commitlint/config-conventional@19, which .commitlintrc.yml extends
CONVENTIONAL = {"build", "chore", "ci", "docs", "feat", "fix", "perf", "refactor", "revert", "style", "test"}


def lint_sources():
    files = sorted(ROOT.glob(".commitlintrc*")) + sorted(ROOT.glob("commitlint.config.*"))
    files.append(ROOT / ".github" / "workflows" / "commitlint.yml")
    return "\n".join(f.read_text(encoding="utf-8") for f in files if f.is_file())


class CommitTemplate(unittest.TestCase):
    def test_every_type_the_template_lists_passes_the_commitlint_type_enum(self):
        line = next(l for l in (ROOT / ".gitmessage").read_text(encoding="utf-8").splitlines()
                    if l.lstrip("# ").startswith("types:"))
        listed = set(line.split("types:", 1)[1].split())
        override = re.search(r"type-enum[^\[]*\[[^\[]*\[([^\]]*)\]", lint_sources())
        allowed = set(re.findall(r"[a-z]+", override.group(1))) if override else CONVENTIONAL
        self.assertEqual(listed - allowed, set(), "template advertises types commitlint rejects")


class InspectorCommits(unittest.TestCase):
    def test_inspector_regression_tests_commit_is_exempt_from_commitlint(self):
        # almnc's inspector must commit with exactly this header; it cannot be reworded
        self.assertIn("Inspector regression tests", lint_sources())


if __name__ == "__main__":
    unittest.main()

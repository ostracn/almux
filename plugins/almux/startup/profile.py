import filecmp
import json
import os
import re
import shutil
import tempfile
from pathlib import Path
MD_FROM_ADDED_DIR = "CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD"

def off_names(cfg) -> list:
    """Short names of everything switched off: plugin names (`claude-mem`) and skill names."""
    p = cfg["profile"]
    return sorted({x.split("@")[0] for x in p["off_plugins"]} | set(p["off_skills"]))  # the one list: adding a plugin there covers all of the profile


def is_off_hook(hook, cfg) -> bool:
    command = (hook.get("command", "") if isinstance(hook, dict) else "").lower()
    return any(pattern.lower() in command for pattern in [*cfg["profile"]["off_hooks"], *off_names(cfg)])


def strip_hooks(hooks, cfg):
    """`hooks` of a settings file without the commands that match `off_hooks`; groups and events left empty go too."""
    out = {}
    for event, groups in (hooks or {}).items():
        kept = []
        for group in groups if isinstance(groups, list) else []:
            inner = [h for h in group.get("hooks", []) if not is_off_hook(h, cfg)] if isinstance(group, dict) else []
            if inner:
                kept.append({**group, "hooks": inner})
        if kept:
            out[event] = kept
    return out


def _names_word(names, text): return any(re.search(rf"(?<![\w-]){re.escape(n)}(?![\w-])", text, re.I) for n in names)


def drop_sections(text: str, names) -> str:
    """Markdown without the sections whose heading names one of `names` (up to the next heading of the same or a higher level)."""
    out, skip = [], 0
    for line in text.splitlines():
        if re.match(r"\s*<!--.*-->\s*$", line) and _names_word(names, line):
            continue  # a marker such as <!-- logbook:start -->
        head = re.match(r"(#+)\s+(.*)", line)
        if head:
            level = len(head.group(1))
            if skip and level <= skip:
                skip = 0
            if not skip and _names_word(names, head.group(2)):
                skip = level
        if not skip:
            out.append(line)
    return "\n".join(out).rstrip() + "\n"


def claude_md(folder: Path, cfg) -> str:
    """The user's CLAUDE.md with each `@file` line replaced by that file's text, minus the off plugins' sections."""
    try:
        text = (folder / "CLAUDE.md").read_text(encoding="utf-8")
    except OSError:
        return ""

    def include(match):
        try:
            return (folder / match.group(1)).read_text(encoding="utf-8")
        except OSError:
            return match.group(0)

    text = re.sub(r"(?m)^@(\S+)\s*$", include, text)
    return drop_sections(text, off_names(cfg))


def _remove(path: Path):
    if path.is_symlink():
        path.unlink()
        return
    try:
        os.rmdir(path)  # a junction is removed, never its target; a real folder with files fails
    except OSError:
        shutil.rmtree(path) if path.is_dir() else path.unlink()


def _link(src: Path, dst: Path):
    """A link to a folder where one can be made (a junction on Windows needs no rights), else a copy."""
    if src.is_dir():
        try:
            os.symlink(src, dst, target_is_directory=True)
            return
        except OSError:
            pass
        if os.name == "nt":
            import _winapi

            # CreateJunction can leave an empty directory on access denied.
            # Keep that partial result private so the copy fallback can run.
            with tempfile.TemporaryDirectory(dir=dst.parent, suffix=".tmp") as folder:
                junction = Path(folder) / "link"
                try:
                    _winapi.CreateJunction(str(src.resolve()), str(junction))
                except OSError:
                    pass
                else:
                    junction.rename(dst)
                    return
        shutil.copytree(src, dst)
    else:
        shutil.copy2(src, dst)


def _tmp(path: Path) -> Path:
    """A temp name of this process: two launches at once never write the same one."""
    return path.with_name(f"{path.name}.{os.getpid()}.tmp")


def _put(path: Path, text: str):
    """Write `text` to `path` only when it differs, and by replacing the file whole: a running session never reads half of it."""
    try:
        if path.read_text(encoding="utf-8") == text:
            return
    except OSError:
        pass
    tmp = _tmp(path)
    tmp.write_text(text, encoding="utf-8")
    try:
        os.replace(tmp, path)
    except OSError:
        tmp.unlink(missing_ok=True)
        try:
            if path.read_text(encoding="utf-8") == text:  # another launch won the race with the same text
                return
        except OSError:
            pass
        raise


def _same_tree(a: Path, b: Path) -> bool:
    d = filecmp.dircmp(a, b)
    return not (d.left_only or d.right_only or d.diff_files or d.funny_files) and all(_same_tree(a / n, b / n) for n in d.common_dirs)


def _current(src: Path, dst: Path) -> bool:
    """True when `dst` already is what `_link(src, dst)` makes: a link to the folder, a copy of it, or a file with the same bytes."""
    try:
        if src.is_dir():
            if dst.is_symlink() or getattr(os.path, "isjunction", lambda _: False)(dst):
                return os.path.samefile(src, dst)
            return dst.is_dir() and _same_tree(src, dst)  # the copy made where no link can be made
        return dst.is_file() and not dst.is_symlink() and filecmp.cmp(src, dst, shallow=False)
    except OSError:  # a link whose target is gone
        return False


def _swap(src: Path, dst: Path):
    """Put a fresh link or copy of `src` where `dst` is, under a temp name first, so `dst` is missing only for one rename.

    shortcut: the rename is not atomic with the removal of the old `dst`; a reader can miss it for that instant."""
    tmp = _tmp(dst)
    if os.path.lexists(tmp):
        _remove(tmp)
    if src.is_dir():
        _link(src, tmp)
        _remove(dst)
        os.replace(tmp, dst)
    else:
        shutil.copy2(src, tmp)
        os.replace(tmp, dst)


def mirror(source: Path, dest: Path, cfg):
    """Make `dest/.claude/{skills,agents,commands}` hold links to the user's, without the off skills.

    Only what differs is touched, so a session that is running from this folder never finds it emptied."""
    skip = set(cfg["profile"]["off_skills"])
    for kind in ("skills", "agents", "commands"):
        folder = dest / ".claude" / kind
        folder.mkdir(parents=True, exist_ok=True)
        want = {}
        if (source / kind).is_dir():
            for item in sorted((source / kind).iterdir()):
                stem = item.name[:-3] if item.name.endswith(".md") else item.name
                if not (item.name.startswith(".") or (kind == "skills" and stem in skip)):
                    want[item.name] = item
        for old in folder.iterdir():
            if old.name not in want and not old.name.endswith(".tmp"):  # a .tmp is another launch at work
                _remove(old)
        for name, item in want.items():
            target = folder / name
            if os.path.lexists(target):
                if not _current(item, target):
                    _swap(item, target)
                continue
            try:
                _link(item, target)
            except FileExistsError:  # another launch linked it between our check and our link
                if not _current(item, target):
                    raise



def prepare(source, dest, filters):
    cfg = {"profile": {key: filters.get(key, []) for key in ("off_plugins","off_skills","off_hooks")}}
    rules = cfg["profile"]
    settings_path = source / "settings.json"
    user = json.loads(settings_path.read_text(encoding="utf-8-sig")) if settings_path.exists() else {}
    user["enabledPlugins"] = {**user.get("enabledPlugins",{}), **dict.fromkeys(rules["off_plugins"],False)}
    user["skillOverrides"] = {**user.get("skillOverrides",{}), **dict.fromkeys(rules["off_skills"],"off")}
    if "hooks" in user:
        user["hooks"] = strip_hooks(user["hooks"],cfg)
    md = claude_md(source,cfg)
    if md:
        _put(dest / "CLAUDE.md", md)
        user["claudeMdExcludes"] = [*user.get("claudeMdExcludes",[]), (source / "CLAUDE.md").as_posix()]
        user["env"] = {**user.get("env",{}), MD_FROM_ADDED_DIR:"1"}
    mirror(source,dest,cfg)
    return user

"""Read one checkout as the admitted workload. No mutable Git operations or fetches."""
import base64
import collections
import contextlib
import functools
import hashlib
import json
import os
import re
import resource
import signal
import stat
import subprocess
import sys
import threading
import time


MIB = 1024 * 1024
MAX_BLOB = MIB // 2
MAX_STATE = 16 * MIB
MAX_PATHS = 65536
MAX_LISTING = 12 * MIB
MAX_READ = 256 * MIB
OPENED_NOTICE = "Opened during this turn. Compared against the initial checkout commit."
EXCLUDED_NOTICE = "Unchanged upstream imports excluded."
DIR = os.O_DIRECTORY | os.O_NOFOLLOW
READ = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK
OID = re.compile(r"(?:[a-f0-9]{40}|[a-f0-9]{64})")
KEY = re.compile(r"(?:[a-f0-9]{32}|[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12})")
GIT_ENV = {
    "PATH": "/usr/bin:/bin",
    # Git eagerly expands ~/ in repository settings, even for rev-parse.
    # Use a non-directory so includes cannot reach the workload's home.
    "HOME": "/dev/null",
    "LC_ALL": "C",
    "GIT_CONFIG_NOSYSTEM": "1",
    "GIT_CONFIG_GLOBAL": "/dev/null",
    "GIT_OPTIONAL_LOCKS": "0",
    "GIT_NO_REPLACE_OBJECTS": "1",
    "GIT_GRAFT_FILE": "/dev/null",
    "GIT_NO_LAZY_FETCH": "1",
    "GIT_ALLOW_PROTOCOL": "",
    "GIT_TERMINAL_PROMPT": "0",
}
# Match the delegation exclusions and omit common local credential files.
PRIVATE = set("""
.git .codex .claude .agents .config .ssh .gnupg .aws .cache .local node_modules
.git-credentials .netrc .npmrc .pypirc .env .gitconfig .opencode .gemini .antigravity
.acp .kiro .vibe .kube .docker .gcloud .secrets .password-store .cairn-review .authinfo .pgpass
id_rsa id_dsa id_ed25519 id_ecdsa credentials credentials.json secrets.json .yarnrc
""".split())
TEMPLATES = {".env.example", ".env.sample", ".env.template"}


class Unavailable(Exception):
    pass


class InventoryLimit(Unavailable):
    pass


class TimedOut(Exception):
    pass


def encode(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode()


def workload_config_home():
    config = os.environ.get("XDG_CONFIG_HOME", "")
    return config if os.path.isabs(config) else os.path.join(os.environ["HOME"], ".config")


def workload_config_files():
    # Git reads XDG first, then the legacy home file, then the repository.
    for path in (os.path.join(workload_config_home(), "git", "config"),
                 os.path.join(os.environ["HOME"], ".gitconfig")):
        if os.path.isfile(path):
            yield path


def workload_path(key):
    local = git("config", "--null", "--get", key, limit=4096, status=(0, 1))
    if local:
        # Expand only this specific local value. A non-home path already
        # applies directly through Git's own repository configuration.
        if not local.endswith(b"\0") or b"\0" in local[:-1]:
            raise Unavailable
        if local.startswith(b"~/"):
            return os.fsencode(os.environ["HOME"]) + local[1:-1]
        return None

    # Read just this path, with Git's include and tilde handling. The legacy
    # home file takes precedence over XDG, and repository settings win over
    # both. An invalid optional global file must not disable standard ignores.
    for path in reversed(list(workload_config_files())):
        value = git("config", "--file", path, "--includes", "--type=path", "--null",
                    "--get", key, limit=4096, status=(0, 1, 128))
        if not value:
            continue
        if not value.endswith(b"\0") or b"\0" in value[:-1]:
            raise Unavailable
        return value[:-1]
    return None


@functools.cache
def attributes_file():
    return workload_path("core.attributesFile")


@functools.cache
def checkout_flags():
    # Query only settings interpreted here. Do not pass config files,
    # arbitrary driver settings, filters or commands to checkout operations.
    pattern = r"^(core\.(autocrlf|filemode|symlinks)|diff\..*\.binary)$"
    flags = {}
    for path in [*workload_config_files(), None]:
        options = ["--file", path, "--includes"] if path else []
        raw = git("config", *options, "--null", "--type=bool-or-str", "--get-regexp", pattern,
                  status=(0, 1, 128) if path else (0, 1))
        for record in raw.split(b"\0"):
            if record:
                key, _, value = record.partition(b"\n")
                flags[key] = value.lower()
    return flags


def git(*args, limit=4 * MIB, cwd=None, descriptors=(), status=(0,)):
    command = ["/usr/bin/git", "-c", "core.fsmonitor=false", "-c", "core.hooksPath=/dev/null"]
    if cwd is None:
        command.extend(["--git-dir=.git", "--work-tree=."])
    environment = GIT_ENV
    if args[:2] == ("config", "--file"):
        environment = dict(GIT_ENV, HOME=os.environ["HOME"], XDG_CONFIG_HOME=workload_config_home())
    elif args[0] in ("ls-files", "check-attr"):
        # Only the relevant path (or its XDG default) goes to Git.
        environment = dict(GIT_ENV, XDG_CONFIG_HOME=workload_config_home())
        if args[0] == "ls-files":
            key, path = b"core.excludesFile", workload_path("core.excludesFile")
        else:
            key, path = b"core.attributesFile", attributes_file()
        if path is not None:
            command.extend(["-c", key + b"=" + path])
    with subprocess.Popen(
        [*command, *args], env=environment, cwd=cwd, pass_fds=descriptors,
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
    ) as process:
        try:
            data = process.stdout.read(limit + 1)
            if len(data) > limit and args[0] == "cat-file" and b"\0" in data:
                # Only a binary marker is needed for oversized Git objects.
                return b"\0"
            if len(data) > limit and args[0] in ("ls-tree", "ls-files"):
                raise InventoryLimit
            if len(data) > limit or process.wait() not in status:
                raise Unavailable
            return data
        finally:
            if process.poll() is None:
                process.kill()


def resolve(ref):
    try:
        value = git("rev-parse", "--verify", "--end-of-options", ref + "^{commit}").strip().decode()
        if OID.fullmatch(value):
            return value
    except Unavailable:
        pass
    return None


def worktree_metadata(name, limit):
    # Read a bounded per-worktree Git file without following links.
    root = os.fsdecode(git("rev-parse", "--absolute-git-dir", limit=4096).removesuffix(b"\n"))
    if not os.path.isabs(root) or os.path.normpath(root) != root:
        raise Unavailable
    try:
        with directory("/", root.split("/")[1:]) as parent:
            try:
                info = os.stat(name, dir_fd=parent, follow_symlinks=False)
            except FileNotFoundError:
                return None
            if (not stat.S_ISREG(info.st_mode) or info.st_nlink != 1
                    or not 0 < info.st_size <= limit):
                raise Unavailable
            with os.fdopen(os.open(name, READ, dir_fd=parent), "rb") as source:
                if os.fstat(source.fileno()) != info:
                    raise Unavailable
                data = source.read(info.st_size + 1)
                end = os.fstat(source.fileno())
                if (len(data) != info.st_size or end.st_mtime_ns != info.st_mtime_ns
                        or end.st_ctime_ns != info.st_ctime_ns):
                    raise Unavailable
                return data
    except OSError:
        raise Unavailable from None


def pending_merge_heads():
    # rev-parse MERGE_HEAD returns only the first entry.
    data = worktree_metadata("MERGE_HEAD", 16 * 65)
    if data is None:
        return ()
    refs = data.removesuffix(b"\n").decode("ascii", "replace").split("\n")
    if len(refs) > 16 or not all(OID.fullmatch(ref) for ref in refs):
        raise Unavailable
    heads = tuple(resolve(ref) for ref in refs)
    if not all(heads) or len(set(heads)) != len(heads):
        raise Unavailable
    return heads


def fetch_heads():
    # A one-off fetch need not update a remote-tracking ref. FETCH_HEAD
    # also lists fetched tags outside the merge candidates. Never expose
    # the descriptions or pass them to Git, as they can contain URLs.
    data = worktree_metadata("FETCH_HEAD", 256 * 1024)
    if not data:
        return set()
    rows = data.removesuffix(b"\n").split(b"\n")
    if len(rows) > 1024:
        raise Unavailable
    objects = set()
    for row in rows:
        fields = row.split(b"\t", 2)
        if len(fields) != 3 or fields[1] not in (b"", b"not-for-merge"):
            raise Unavailable
        oid = fields[0].decode("ascii", "replace")
        if not OID.fullmatch(oid):
            raise Unavailable
        objects.add(oid)
    # Peel annotated tags, ignoring non-commit objects and stale entries.
    records = git("rev-list", "--ignore-missing", "--no-walk=unsorted", *sorted(objects), "--")
    return {sha for sha in records.decode().splitlines() if OID.fullmatch(sha)}


def path_name(raw, warnings):
    try:
        path = raw.decode()
    except UnicodeError:
        warnings.add("Some filenames are not valid UTF-8 and were omitted.")
        return None
    if len(raw) > 256 or "\\" in path or not path.isprintable():
        warnings.add("Some unsupported filenames or paths over 256 bytes were omitted.")
        return None
    for part in path.lower().split("/"):
        if part in ("", ".", "..") or part in PRIVATE:
            return None
        if part.startswith(".env.") and part not in TEMPLATES:
            return None
        if part.endswith((".pem", ".key", ".p12", ".pfx", ".jks", ".keystore")):
            return None
    return path


GITLINK_WARNING = "Submodules show recorded Git pointers only. Nested checkouts are not inspected."


def tree(commit, warnings):
    if not commit or not OID.fullmatch(commit):
        raise Unavailable
    result = {}
    for entry in git("ls-tree", "-r", "-z", commit, "--", limit=MAX_LISTING).split(b"\0"):
        if not entry:
            continue
        header, raw = entry.split(b"\t", 1)
        mode, kind, oid = header.decode().split()
        path = path_name(raw, warnings)
        if path and kind in ("blob", "commit") and OID.fullmatch(oid):
            result[path] = [mode, oid]
            if mode == "160000":
                warnings.add(GITLINK_WARNING)
        if len(result) > MAX_PATHS:
            raise InventoryLimit
    return result


@contextlib.contextmanager
def directory(root, components):
    fd = os.open(root, DIR)
    try:
        for part in components:
            nested = os.open(part, DIR, dir_fd=fd)
            os.close(fd)
            fd = nested
        yield fd
    finally:
        os.close(fd)


def scan_order(paths):
    # A large asset directory sorting before src/ must not consume the
    # whole byte budget. Recheck deferred files with the same safeguards.
    large = []
    for path in sorted(paths, key=lambda p: ("vendor" in p.split("/"), p)):
        yield path, large
    for path in large:
        yield path, None


def read_file(path, remaining, deferred):
    parts = path.split("/")
    with directory(".", parts[:-1]) as parent:
        info = os.stat(parts[-1], dir_fd=parent, follow_symlinks=False)
        if stat.S_ISLNK(info.st_mode):
            return "120000", os.readlink(os.fsencode(parts[-1]), dir_fd=parent)
        if stat.S_ISDIR(info.st_mode):
            return None, None
        if (not stat.S_ISREG(info.st_mode) or info.st_nlink != 1
                or info.st_size > min(16 * MIB, remaining)):
            raise Unavailable

        if deferred is not None and info.st_size > MAX_BLOB:
            deferred.append(path)
            return None

        with os.fdopen(os.open(parts[-1], READ, dir_fd=parent), "rb") as source:
            if os.fstat(source.fileno()) != info:
                raise Unavailable
            data = source.read(info.st_size + 1)
            end = os.fstat(source.fileno())
            if (len(data) != info.st_size or end.st_mtime_ns != info.st_mtime_ns
                    or end.st_ctime_ns != info.st_ctime_ns):
                raise Unavailable
        return ("100755" if info.st_mode & stat.S_IXUSR else "100644"), data


def blob_id(head, data):
    digest = hashlib.sha1() if len(head) == 40 else hashlib.sha256()
    digest.update(f"blob {len(data)}\0".encode())
    digest.update(data)
    return digest.hexdigest()


def attributes(paths, names, source=None):
    # check-attr reads per-path settings without running filters or diff
    # drivers. Limit each batch to 512 paths of at most 256 bytes.
    paths = sorted(paths)
    options = ["--source=" + source] if source else []
    width = 3 * len(names)
    for offset in range(0, len(paths), 512):
        batch = paths[offset:offset + 512]
        raw = git("check-attr", "-z", *options, *names, "--", *batch)
        entries = raw.removesuffix(b"\0").split(b"\0")
        if len(entries) != width * len(batch):
            raise Unavailable
        for i in range(0, len(entries), width):
            path = entries[i].decode()
            if path != batch[i // width]:
                raise Unavailable
            yield path, entries[i + 2:i + width:3]


def binary_diff(diff):
    # Git's built-in "binary" macro expands to -diff -merge -text.
    return diff == b"unset" or (diff not in (b"set", b"unspecified")
                                and checkout_flags().get(b"diff." + diff + b".binary") == b"true")


def checkout_rules(paths, warnings):
    automatic = checkout_flags().get(b"core.autocrlf") in (b"true", b"input")
    rules = {}
    binary = set()
    names = ("text", "eol", "crlf", "ident", "working-tree-encoding", "filter", "diff")
    for path, values in attributes(paths, names):
        text, eol, legacy, ident, encoding, driver, diff = values
        if text == b"unspecified":
            text = legacy
        newline = None
        if text != b"unset":
            if text == b"auto":
                newline = "auto"
            elif text in (b"set", b"input") or eol in (b"lf", b"crlf"):
                newline = "text"
            elif automatic:
                newline = "auto"
        if driver not in (b"unspecified", b"unset"):
            warnings.add("External filters were not run. Their checkout changes may appear in the patch.")
        if binary_diff(diff):
            binary.add(path)
        rules[path] = newline, ident == b"set", encoding
    return rules, binary


ENCODINGS = {
    b"UTF8": "utf-8", b"UTF16": "utf-16",
    b"UTF16LE": "utf-16-le", b"UTF16BE": "utf-16-be",
    b"UTF32": "utf-32", b"UTF32LE": "utf-32-le", b"UTF32BE": "utf-32-be",
    b"ISO88591": "latin-1", b"WINDOWS1252": "cp1252",
}


def checkout_bytes(data, rules, indexed, warnings):
    newline, ident, encoding = rules
    if data and encoding not in (b"unspecified", b"unset"):
        # Never pass an arbitrary repository-supplied codec name to Python.
        codec = ENCODINGS.get(encoding.upper().replace(b"-", b""))
        try:
            if not codec:
                raise Unavailable
            data = data.decode(codec).encode("utf-8")
        except (UnicodeError, Unavailable):
            warnings.add("Files with unsupported or invalid working-tree encodings were omitted.")
            raise Unavailable from None
    if b"\r\n" in data:
        data = canonical_text(data, newline, indexed)
    if ident:
        data = re.sub(rb"\$Id:[^$\n]*\$", b"$Id$", data)
    return data


def canonical_text(data, rule, indexed):
    if not rule:
        return data
    normalized = data.replace(b"\r\n", b"\n")
    if rule == "text":
        return normalized

    # Git's automatic mode preserves binaries and already indexed CRLF blobs.
    # Avoid a blob lookup for an unchanged checkout in either representation.
    if b"\0" in normalized or b"\r" in normalized:
        return data
    printable = b"\b\t\n\f\x1b" + bytes(range(32, 127)) + bytes(range(128, 256))
    controls = len(normalized.translate(None, printable))
    controls -= int(normalized.endswith(b"\x1a"))
    if controls > (len(normalized) - normalized.count(b"\n") - controls) // 128:
        return data
    if indexed and blob_id(indexed, normalized) != indexed:
        if blob_id(indexed, data) == indexed:
            return data
        if b"\r\n" in git("cat-file", "blob", indexed, limit=MAX_BLOB):
            return data
    return normalized


def worktree(head, committed, warnings):
    # Avoid git status and git add. Either can run arbitrary clean filters.
    listing = ["ls-files", "-t", "-z", "--stage", "--cached", "--others", "--exclude-standard"]
    index = git(*listing, limit=MAX_LISTING)
    trust_filemode = checkout_flags().get(b"core.filemode") != b"false"
    plain_symlinks = checkout_flags().get(b"core.symlinks") == b"false"
    plain_links = set()
    executable = set()
    gitlinks = {}
    paths = set()
    untracked = set()
    ignored = set()
    indexed = {}
    conflicts = collections.defaultdict(list)
    for entry in index.split(b"\0"):
        if not entry:
            continue
        raw = entry[2:]
        metadata = None
        if not entry.startswith(b"? "):
            metadata, raw = raw.split(b"\t", 1)
        path = path_name(raw, warnings)
        if path:
            if metadata:
                mode, oid, stage = metadata.decode().split()
                if mode == "160000":
                    warnings.add(GITLINK_WARNING)
                    if stage in ("0", "2") and OID.fullmatch(oid):
                        gitlinks[path] = [mode, oid]
                if not trust_filemode and mode == "100755" and stage in ("0", "2"):
                    executable.add(path)
                if mode == "120000" and stage in ("0", "2") and plain_symlinks:
                    plain_links.add(path)
                if stage != "0":
                    conflicts[path].append(metadata.decode())
                elif OID.fullmatch(oid):
                    indexed[path] = oid
            else:
                untracked.add(path)
            if entry.startswith(b"S "):
                ignored.add(path)
            else:
                paths.add(path)
        if len(paths) + len(ignored) > MAX_PATHS:
            raise InventoryLimit

    rules, binary = checkout_rules(paths, warnings)
    dirty = {}
    contents = {}
    remaining = MAX_READ
    saved = 0
    for path, deferred in scan_order(committed.keys() | paths):
        if path in ignored:
            continue
        if path not in paths:
            # A staged deletion may leave a private ignored replacement.
            dirty[path] = None
            continue
        # A gitlink belongs to the superproject's index. Its target object
        # can live exclusively in a different repository.
        if path in gitlinks:
            if gitlinks[path] != committed.get(path):
                dirty[path] = gitlinks[path]
            continue
        try:
            entry = read_file(path, remaining, deferred)
            if entry is None:
                continue
            mode, data = entry
        except (FileNotFoundError, NotADirectoryError):
            mode, data = None, None
        except (OSError, Unavailable):
            ignored.add(path)
            continue

        blob = None
        if data is not None:
            remaining -= len(data)
            # core.symlinks=false checks out the raw link target as a plain
            # file. Preserve its index mode and bypass text conversions.
            if path in plain_links:
                mode = "120000"
            elif not trust_filemode and mode != "120000":
                mode = "100755" if path in executable else "100644"
            if mode != "120000":
                try:
                    data = checkout_bytes(data, rules[path], indexed.get(path), warnings)
                except Unavailable:
                    ignored.add(path)
                    continue
            oid = blob_id(head, data)
            blob = [mode, oid]
            if (committed.get(path) != blob and mode != "120000"
                    and oid not in contents and path not in binary):
                if b"\0" in data:
                    contents[oid] = None
                elif len(data) <= MAX_BLOB and saved + len(data) <= 8 * MIB:
                    contents[oid] = base64.b64encode(data).decode()
                    saved += len(data)
        if committed.get(path) != blob:
            dirty[path] = blob

    if git(*listing, limit=MAX_LISTING) != index or resolve("HEAD") != head:
        raise Unavailable
    return dict(head=head, dirty=dirty, contents=contents, binary=sorted(binary), skipped=sorted(ignored),
                conflicts=conflicts, warnings=sorted(warnings), untracked=sorted(untracked))


def hidden_untracked(start, committed, final):
    # The final Git listing omits newly ignored files. Check only whether
    # a former untracked path still exists, without reading its contents
    # or following symlinks. Keep real deletions and tracked index removals.
    hidden = set()
    for path in set(start.get("untracked", ())) - committed.keys() - final.keys():
        parts = path.split("/")
        try:
            with directory(".", parts[:-1]) as parent:
                info = os.stat(parts[-1], dir_fd=parent, follow_symlinks=False)
                if not stat.S_ISDIR(info.st_mode):
                    hidden.add(path)
        except (FileNotFoundError, NotADirectoryError):
            continue
        except OSError:
            hidden.add(path)
    return hidden


def possibly_unignored(initial, final, untracked):
    # Compare visible ignore rules before import attribution adjusts the
    # baseline. Do not list or store the paths Git ignored at turn start.
    changed = {
        os.path.dirname(path) for path in initial.keys() | final.keys()
        if os.path.basename(path) == ".gitignore" and initial.get(path) != final.get(path)
    }
    if not changed:
        return False
    for path in untracked:
        if path in initial or path not in final:
            continue
        parent = os.path.dirname(path)
        while True:
            if parent in changed and path != os.path.join(parent, ".gitignore"):
                return True
            if not parent:
                break
            parent = os.path.dirname(parent)
    return False


def overlay(committed, snapshot):
    result = committed.copy()
    for path, blob in snapshot["dirty"].items():
        if blob:
            result[path] = blob
        else:
            result.pop(path, None)
    return result


def before(root, key, previous):
    head = resolve("HEAD")
    warnings = set()
    snapshot = worktree(head, tree(head, warnings), warnings)
    # A conflict can span turns. Save only object IDs, never the rebase
    # instructions, branch names or commit subjects.
    for state in ("rebase-merge/", "rebase-apply/"):
        onto = resolve(state + "onto")
        if onto:
            snapshot["rebase"] = [onto, resolve(state + "orig-head"), resolve("REBASE_HEAD")]
            break
    # Checking out a side branch and returning can visit the same HEAD twice.
    # Record the bounded sequence of IDs only, never reflog subjects or URLs.
    snapshot["reflog"] = []
    with contextlib.suppress(Unavailable):
        snapshot["reflog"] = [sha for sha, _ in history()]
    # Record reachable tips before branches, tags or linked worktrees disappear.
    # An incomplete sample can retain extra changes, never prove an import.
    snapshot["known"] = []
    with contextlib.suppress(Unavailable):
        # Match the local clone inventory in project_git.rs. Peel annotated
        # tags and leave non-commit objects out of the verified histories.
        refs = git("for-each-ref", "--count=1024",
                   "--format=%(if:equals=commit)%(objecttype)%(then)%(objectname)"
                   "%(else)%(if:equals=commit)%(*objecttype)%(then)%(*objectname)%(end)%(end)",
                   "refs/heads", "refs/remotes", "refs/tags").decode().splitlines()
        known = {sha for sha in refs if OID.fullmatch(sha)}
        events = list(history("--all", 512))
        known.update(sha for sha, _ in events)
        snapshot["known"] = sorted(known)
        # A rebase that drops every pick can finish at an already known
        # upstream tip. Distinguish that from a rebase before the turn.
        snapshot["rebased"] = sorted({sha for sha, action in events if REBASE_FINISH.fullmatch(action)})
    data = encode(snapshot)
    if len(data) > MAX_STATE:
        raise Unavailable
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW
    with os.fdopen(os.open(key, flags, 0o600, dir_fd=root), "wb") as target:
        target.write(data)
    if KEY.fullmatch(previous) and previous + ".snapshot" != key:
        obsolete = previous + ".snapshot"
        with contextlib.suppress(OSError):
            info = os.stat(obsolete, dir_fd=root, follow_symlinks=False)
            if stat.S_ISREG(info.st_mode) and info.st_nlink == 1:
                os.unlink(obsolete, dir_fd=root)
    print(hashlib.sha256(data).hexdigest())


def load(root, key, digest):
    with os.fdopen(os.open(key, READ, dir_fd=root), "rb") as source:
        info = os.fstat(source.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or info.st_size > MAX_STATE:
            raise Unavailable
        data = source.read(MAX_STATE + 1)
        if hashlib.sha256(data).hexdigest() != digest:
            raise Unavailable
    # Retries can arrive after a terminal capture. Reuse this authenticated
    # state until orphan cleanup instead of silently shifting the turn base.
    return json.loads(data)


def feed(fd, data):
    with contextlib.suppress(BrokenPipeError):
        with os.fdopen(fd, "wb") as writer:
            writer.write(data)


def patch(old, new):
    if not old or not new:
        yield b"@@ -1 +1 @@"
        marker = b"-" if old else b"+"
        for line in (old or new).removesuffix(b"\n").split(b"\n"):
            yield marker + line
        return

    # Anonymous pipes keep the patch independent of worktree attributes, local
    # diff drivers, the index and any files the workload can substitute by name.
    with contextlib.ExitStack() as stack:
        inputs = []
        for data in (old, new):
            read, write = os.pipe()
            stack.callback(os.close, read)
            inputs.append(read)
            threading.Thread(target=feed, args=(write, data), daemon=True).start()
        data = git("diff", "--no-index", "--no-ext-diff", "--no-textconv", "--",
                   *(f"/dev/fd/{fd}" for fd in inputs),
                   cwd="/", descriptors=tuple(inputs), status=(0, 1))
    yield from data.split(b"\n")


def blob_bytes(blob, contents):
    if not blob:
        return b""
    mode, oid = blob
    if mode == "160000" and OID.fullmatch(oid):
        return f"Subproject commit {oid}\n".encode()
    if mode not in ("100644", "100755") or not OID.fullmatch(oid):
        raise Unavailable
    if oid in contents:
        return b"\0" if contents[oid] is None else base64.b64decode(contents[oid])
    return git("cat-file", "blob", oid, limit=MAX_BLOB)


def hunk_occurrences(left, counts):
    # Distinguish identical edits to different occurrences in the same
    # preimage. Count exact whole-line windows, including overlapping ones.
    # An unrelated insertion before a hunk does not change this ordinal.
    lines = left.removesuffix(b"\n").split(b"\n")
    framed = b"\n" + left.removesuffix(b"\n") + b"\n"
    position = offset = 0
    budget = 16 * MIB
    matches = 16384

    def occurrence(first, length):
        nonlocal position, offset, budget, matches
        if not length:
            return 0
        start = first - 1
        window = lines[start:start + length]
        if any(counts[line] == 1 for line in window):
            return 0
        while position < start:
            offset += len(lines[position]) + 1
            position += 1
        needle = b"\n" + b"\n".join(window) + b"\n"
        budget -= offset + len(needle)
        if budget < 0:
            # Fall back to the exact line on highly repetitive inputs.
            return -first
        ordinal = cursor = 0
        while True:
            found = framed.find(needle, cursor, offset + len(needle) - 1)
            if found < 0:
                return ordinal
            matches -= 1
            if matches < 0:
                return -first
            ordinal += 1
            cursor = found + 1

    return occurrence


def fill(file, old, new, contents, budget):
    # Git's no-newline marker describes one side of the file. It is not a
    # numbered line and must never become part of a comment's excerpt.
    sides = []
    for flag, blob in (("oldNoNewline", old), ("newNoNewline", new)):
        try:
            data = blob_bytes(blob, contents)
            if b"\0" in data:
                file["binary"] = True
                continue
            data.decode()
        except UnicodeError:
            file["binary"] = True
            continue
        except Unavailable:
            file["truncated"] = True
            continue
        if data and not data.endswith(b"\n"):
            file[flag] = True
            budget -= len(encode({flag: True}))
        sides.append(data)
    if file["binary"] or file["truncated"]:
        return
    left, right = sides
    if left == right:
        return

    # A hunk can omit a second occurrence thousands of lines away. Verify
    # both full sides independently before making an anchor relocatable.
    left_counts = collections.Counter(left.split(b"\n"))
    right_counts = collections.Counter(right.split(b"\n"))
    occurrence = hunk_occurrences(left, left_counts)
    old_line = new_line = None
    for raw in patch(left, right):
        if raw.startswith(b"@@ "):
            header = re.match(rb"@@ -(\d+)(?:,(\d+))? \+(\d+)", raw)
            old_line, new_line = int(header[1]), int(header[3])
            ordinal = occurrence(old_line, int(header[2] or 1)) if left and right else 0
            continue
        if old_line is None or raw[:1] not in (b"+", b"-", b" "):
            continue
        line = {}
        if ordinal:
            line["oldOccurrence"] = ordinal
            ordinal = 0
        if raw[:1] != b"+":
            line["oldLine"] = old_line
            old_line += 1
        else:
            file["added"] += 1
        if raw[:1] != b"-":
            line["newLine"] = new_line
            new_line += 1
        else:
            file["removed"] += 1
        if not file["truncated"]:
            text = raw[1:]
            line["text"] = text.decode()
            if line["text"].strip():
                if "oldLine" in line and left_counts[text] == 1:
                    line["oldUnique"] = True
                if "newLine" in line and right_counts[text] == 1:
                    line["newUnique"] = True
            budget -= len(encode(line)) + 1
            if budget >= 0 and len(raw) <= 8192:
                file["lines"].append(line)
            else:
                file["truncated"] = True


def renames(old, new, ignored=frozenset()):
    # Only unique identical objects establish a move. Keep all possible
    # endpoints of ambiguous moves visible for review.
    deleted = collections.defaultdict(list)
    added = collections.defaultdict(list)
    for path in old.keys() - new.keys() - ignored:
        deleted[old[path][1]].append(path)
    for path in new.keys() - old.keys() - ignored:
        added[new[path][1]].append(path)
    moved = {}
    ambiguous = set()
    for oid in deleted.keys() & added.keys():
        if len(deleted[oid]) == len(added[oid]) == 1:
            moved[added[oid][0]] = deleted[oid][0]
        else:
            ambiguous.update(deleted[oid])
            ambiguous.update(added[oid])
    return moved, ambiguous


def changes(old, new, hidden, conflicts):
    changed = sorted(path for path in (old.keys() | new.keys() | conflicts) - hidden
                     if old.get(path) != new.get(path) or path in conflicts)
    renamed, _ = renames(old, new, hidden | conflicts)
    sources = set(renamed.values())
    for path in changed:
        if path in sources:
            continue
        previous = renamed.get(path, path)
        left, right = old.get(previous), new.get(path)
        if path in conflicts:
            kind = "conflict"
        elif path in renamed:
            kind = "renamed"
        elif not left:
            kind = "added"
        elif not right:
            kind = "deleted"
        else:
            kind = "modified"
        fingerprint = hashlib.sha256(encode([kind, previous, path, left, right])).hexdigest()
        file = dict(path=path, kind=kind, added=0, removed=0, binary=False,
                    truncated=False, fingerprint=fingerprint, lines=[])
        if left:
            file["oldMode"] = left[0]
        if right:
            file["newMode"] = right[0]
        if path in renamed:
            file["oldPath"] = previous
        yield file, left, right


@functools.cache
def tree_attributes_supported():
    return b"--source" in git("check-attr", "-h", status=(0, 129))


def historical_attributes_changed(path, tree, checkout):
    if tree is checkout:
        return False
    directory = os.path.dirname(path)
    while True:
        name = os.path.join(directory, ".gitattributes")
        if tree.get(name) != checkout.get(name):
            return True
        if not directory:
            return False
        directory = os.path.dirname(directory)


def binary_paths(view, pending, known, before, after, checkout):
    # A deletion may no longer be present in the checkout. Check both
    # names of renames and, where supported, both recorded trees as well
    # so removing an attribute cannot expose a previously binary side.
    old = {file.get("oldPath", file["path"]) for file, left, _ in pending if left}
    new = {file["path"] for file, _, right in pending if right}
    paths = old | new
    binary = paths & known
    uncertain = set()
    sources = [(None, paths)]
    if paths and tree_attributes_supported():
        sources.append((view["base"], old))
        if view["head"] != view["base"]:
            sources.append((view["head"], new))
    else:
        # Older Git only supports the current checkout or index. Do not
        # substitute their rules when a historical side used different ones.
        for candidates, tree in ((old, before), (new, after)):
            uncertain.update(path for path in candidates
                             if historical_attributes_changed(path, tree, checkout))
    for source, candidates in sources:
        for path, (diff,) in attributes(candidates - binary, ("diff",), source):
            if binary_diff(diff):
                binary.add(path)
    return binary, uncertain - binary


def render(view, old, new, contents, budget, deadline, hidden=frozenset(), conflicts=frozenset(),
           known_binary=frozenset(), checkout=None):
    pending = []
    reserved = budget // 4
    for file, left, right in changes(old, new, hidden, conflicts):
        size = len(encode(file)) + 24
        if budget - size < reserved or len(pending) >= 400:
            view["warnings"].append("File list truncated at the review size limit.")
            break
        budget -= size
        pending.append((file, left, right))
        view["files"].append(file)

    try:
        binary, uncertain = binary_paths(view, pending, known_binary, old, new,
                                         new if checkout is None else checkout)
    except (OSError, Unavailable):
        view["warnings"].append("Git attributes unavailable. File contents omitted.")
        for file, _, _ in pending:
            file["truncated"] = True
        return
    if uncertain:
        view["warnings"].append("Git cannot verify historical attributes. Affected file contents omitted.")
    for file, left, right in pending:
        if file["path"] in binary or file.get("oldPath") in binary:
            # A draft anchored while these same blobs were text is stale.
            file["binary"] = True
            file["fingerprint"] = hashlib.sha256(encode(["binary", file["fingerprint"]])).hexdigest()
            continue
        if file["path"] in uncertain or file.get("oldPath") in uncertain:
            file["truncated"] = True
            file["fingerprint"] = hashlib.sha256(encode(["unverified", file["fingerprint"]])).hexdigest()
            continue
        size = len(encode(file))
        try:
            if budget <= 0 or time.monotonic() >= deadline:
                raise Unavailable
            fill(file, left, right, contents, min(budget, 128 * 1024))
        except (Unavailable, OSError):
            file["truncated"] = True
        budget -= len(encode(file)) - size
    if any(f["truncated"] for f in view["files"]):
        view["warnings"].append("Some patches are truncated or unavailable. Counts may be incomplete.")


def merge_base(first, second):
    bases = git("merge-base", "--all", first, second).decode().splitlines()
    if len(bases) != 1 or not OID.fullmatch(bases[0]):
        raise Unavailable
    return bases[0]


REBASE_FINISH = re.compile(rb"(?:rebase|pull(?: .+?)?) \(finish\): (refs/heads/\S+) onto ([a-f0-9]+)")


def history(ref="HEAD", limit=128, selectors=False):
    # Reflog subjects can contain credentials. Only inspect operation prefixes
    # here, never return or store the subjects.
    fmt = "--format=%H%x09%gD%x09%gs" if selectors else "--format=%H%x09%gs"
    records = git("reflog", "show", "-n", str(limit), fmt, ref, "--")
    for record in records.splitlines():
        sha, _, subject = record.partition(b"\t")
        if OID.fullmatch(sha.decode()):
            if selectors:
                selector, _, subject = subject.partition(b"\t")
                yield sha.decode(), subject, selector
            else:
                yield sha.decode(), subject


def opened_seed(digest, branch):
    if digest.startswith("opened:"):
        # A retry can use the manager's original seed even after reflog expiry.
        seed = digest.removeprefix("opened:")
        if OID.fullmatch(seed) and resolve(seed) == seed:
            return seed
        raise Unavailable

    log = list(history())
    log.reverse()
    if not log or len(log) >= 128:
        raise Unavailable
    seed, first = log[0]

    # A local project is cloned with --no-checkout before Cairn checks out
    # the configured branch. The clone event alone names the source's HEAD.
    # A shallow remote clone already selects its branch. Incremental seeds
    # begin directly with a checkout, detached seeds with an update-ref.
    if first.startswith(b"clone: "):
        if len(log) > 1:
            selected, action = log[1]
            if (action.startswith(b"checkout: moving from ")
                    and action.endswith(b" to " + branch.encode())):
                return selected
        return seed
    if not first or first.startswith((b"checkout: ", b"commit (initial): ")):
        return seed
    raise Unavailable


def commit_parents(commit):
    # Read the commit itself. A shallow boundary can hide parents from rev-list.
    header = git("cat-file", "commit", commit).split(b"\n\n", 1)[0]
    return [line for line in header.splitlines() if line.startswith(b"parent ")]


BranchHistory = collections.namedtuple(
    "BranchHistory", "checkout imports rebases overlaps", defaults=(frozenset(), frozenset()),
)


BRANCH_RENAME = re.compile(rb"Branch: renamed (refs/heads/\S+) to (refs/heads/\S+)")


def branch_logs(events):
    # Git moves the branch's entire reflog on rename. Recover the name at
    # each update by walking backwards from the current selector, requiring
    # consecutive entries and the same commit on both sides of each rename.
    logs = collections.defaultdict(dict)
    for sha, action, selector in events:
        match = re.fullmatch(rb"(refs/heads/\S+)@\{(\d{1,3})\}", selector)
        if match:
            logs[match[1]][int(match[2])] = sha, action
    branches = {}
    for ref, entries in logs.items():
        name = ref
        verified = {}
        for index in range(len(entries)):
            if index not in entries:
                break
            sha, action = entries[index]
            rename = BRANCH_RENAME.fullmatch(action)
            if rename:
                if rename[2] != name or index + 1 not in entries or entries[index + 1][0] != sha:
                    break
                name = rename[1]
            verified[index] = sha, action, name
        branches[ref] = verified
    return branches


def rebased_tip(action, target, result, branches):
    # "git rebase upstream topic" may never check out topic in HEAD's
    # reflog. Match the exact update in the named branch's own reflog.
    command, _, ref = action.partition(b" (finish): returning to ")
    if not ref.startswith(b"refs/heads/") or len(ref) > 1024:
        raise Unavailable
    git("check-ref-format", ref)
    prefix = command + b" (finish): " + ref + b" onto "
    previous = {(entries[index + 1][0], message[len(prefix):])
                for entries in branches.values()
                for index, (sha, message, name) in entries.items()
                if sha == result and name == ref and message.startswith(prefix)
                and index + 1 in entries}
    if not previous:
        # A busy repository can evict an active branch from the shared
        # window. Retain the bounded lookup of the original validated ref.
        entries = list(history(ref))
        previous = {(older[0], message[len(prefix):])
                    for (sha, message), older in zip(entries, entries[1:])
                    if sha == result and message.startswith(prefix)}
    if len(previous) != 1:
        raise Unavailable
    topic, raw = previous.pop()
    onto = raw.decode("ascii", "replace")
    if not OID.fullmatch(onto):
        raise Unavailable
    # Interactive replay can skip a common prefix. HEAD then starts at
    # the last retained commit, even if a fixup rewrites it. Verify the
    # branch's actual destination and the retained part of the old topic.
    if (onto != target and (merge_base(onto, target) != onto
                            or merge_base(topic, target) != target)):
        raise Unavailable
    return topic, onto


def unpaired_rebase(target, previous, replay, parents, head):
    # During a conflict the branch ref has not moved yet. Use Git's saved
    # original tip only when the operation's destination matches as well.
    for state in ("rebase-merge/", "rebase-apply/"):
        if resolve(state + "onto") == target:
            original = resolve(state + "orig-head")
            if not original:
                raise Unavailable
            return original, head

    # A detached rebase has no branch update or finish record. ORIG_HEAD
    # can survive ordinary commits and switching to a branch at the same
    # commit. Verify this suffix without moving the observed rebase result.
    original = resolve("ORIG_HEAD")
    if not original:
        raise Unavailable
    cursor = result = target
    branch = None
    finished = False
    for sha, action in reversed(replay):
        if sha == cursor:
            checkout = re.fullmatch(rb"checkout: moving from (\S+) to (\S+)", action)
            rename = BRANCH_RENAME.fullmatch(action)
            if checkout and checkout[1] in (cursor.encode(), branch):
                branch = checkout[2]
            elif rename and branch and rename[1] == b"refs/heads/" + branch:
                branch = rename[2].removeprefix(b"refs/heads/")
            else:
                raise Unavailable
            finished = True
            continue
        if parents.get(sha) != [cursor]:
            raise Unavailable
        if action.startswith(b"commit: "):
            finished = True
        elif not finished and re.match(rb"^(?:rebase|pull(?: .+?)?) \((?:pick|continue|reword)\):", action):
            result = sha
        else:
            raise Unavailable
        cursor = sha
    attached = git("symbolic-ref", "-q", "HEAD", status=(0, 1)).strip()
    if attached and (not branch or attached != b"refs/heads/" + branch):
        raise Unavailable
    if cursor != head or (original != previous and
                          (previous != target or result == target or original == target)):
        raise Unavailable
    return original, result


def integrated_imports(paths, topic, incoming, result, rebase=False, octopus=False):
    operation = topic, incoming, result
    current = paths[topic]
    other = paths.get(incoming)
    if other and not octopus and merge_base(topic, incoming) == topic:
        # A fast-forward or --no-ff wrapper of a branch that already
        # contains the destination has no new imports of its own.
        return other
    rebases = current.rebases
    if rebase:
        rebases = rebases | {(topic, incoming)}
    if not other or other.checkout == incoming:
        # Visiting the incoming tip earlier did not merge it. Compare the
        # two sides against the result of this actual integration.
        return current._replace(imports=current.imports | {operation: ()}, rebases=rebases)

    # An actual three-way merge can resolve conflicts. Only carry imports
    # from the other branch through cleanly merged paths. Each operation
    # maps to the subsequent integrations that must be checked for conflicts.
    combined = current.imports.copy()
    if other.checkout != current.checkout:
        # Bring across the changes already on the other branch from its
        # common ancestor. Its missing files are not destination deletions.
        common = merge_base(topic, other.checkout)
        if common != other.checkout:
            combined.setdefault((common, other.checkout, other.checkout), (operation,))
    for change, guards in other.imports.items():
        combined.setdefault(change, guards + (operation,))
    return BranchHistory(current.checkout, combined, rebases | other.rebases,
                         current.overlaps | other.overlaps)


def linked_histories(start, branches, tips, deadline):
    # A linked checkout has its own HEAD. Its branch reflog survives removal
    # of the worktree and records both the previous tip and the exact result.
    # Use only the shared, bounded reflog sample. Never open another checkout.
    prior = set(start.get("rebased", start.get("known", ())))
    relevant = {}
    for ref, entries in branches.items():
        if (any(sha in tips for sha, _, _ in entries.values())
                and any(sha not in prior and REBASE_FINISH.fullmatch(action)
                        for sha, action, _ in entries.values())):
            relevant[ref] = entries
    if not relevant:
        return {}

    # Verify all ordinary follow-up commits with a single bounded lookup.
    commits = {sha for entries in relevant.values() for sha, _, _ in entries.values()}
    records = git("rev-list", "--parents", "--no-walk=unsorted", *sorted(commits), "--")
    parents = {}
    for line in records.decode().splitlines():
        sha, *sources = line.split()
        parents[sha] = sources

    histories = collections.defaultdict(dict)
    checks = 128
    for ref, entries in relevant.items():
        branch = None
        for index in sorted(entries, reverse=True):
            sha, action, name = entries[index]
            if index + 1 not in entries:
                branch = None
                continue
            previous = entries[index + 1][0]
            finish = REBASE_FINISH.fullmatch(action)
            if finish and finish[1] == name and sha not in prior:
                target = finish[2].decode()
                if not checks or time.monotonic() >= deadline or not OID.fullmatch(target):
                    raise Unavailable
                checks -= 1
                if merge_base(sha, target) != target:
                    raise Unavailable
                original = branch or BranchHistory(previous, {})
                branch = integrated_imports({previous: original}, previous, target, sha, rebase=True)
            elif not BRANCH_RENAME.fullmatch(action) and parents.get(sha) != [previous]:
                branch = None
            if branch and sha in tips:
                histories[sha][ref] = branch
    return histories


def linked_history(histories, sha, action):
    candidates = histories.get(sha, {})
    for ref, branch in candidates.items():
        # A dropped replay can end at exactly the remote tip. A merge of
        # that remote ref alone must not inherit the linked resolution.
        name = ref.removeprefix(b"refs/heads/")
        if (action.startswith((b"merge " + name + b":", b"merge " + ref + b":"))
                or action.endswith((b" (start): checkout " + name, b" (start): checkout " + ref))):
            return branch
    if len(candidates) == 1:
        branch = next(iter(candidates.values()))
        if all(target != sha for _, target in branch.rebases):
            return branch
    return None


RESET = b"reset: moving to "
REPOSITION = (b"checkout: ", b"rebase: checkout ", b"branch: Reset to ", RESET)


def changed_entries(data, warnings):
    entries = data.split(b"\0")
    for header, raw in zip(entries[::2], entries[1::2]):
        path = path_name(raw, warnings)
        if not path:
            continue
        old_mode, new_mode, old_id, new_id, _ = header[1:].decode().split()
        old = [old_mode, old_id] if old_mode != "000000" else None
        new = [new_mode, new_id] if new_mode != "000000" else None
        yield path, old, new


REBASE_STEP = re.compile(rb"^(?:rebase|pull(?: .+?)?) \(([a-z]+)\):")


def inherited_picks(start, log, warnings, deadline):
    # A clean pick has its own reflog record. A manual resolution uses
    # "continue" or leaves no record at all when the commit becomes empty.
    # Only import picks that match an original patch after the stopped one.
    picks = {}
    if "rebase" not in start:
        return picks
    remaining = 4 * MIB

    def patch_entries(commit):
        nonlocal remaining
        if time.monotonic() >= deadline:
            raise Unavailable
        data = git("diff-tree", "-r", "-z", "--raw", "--no-commit-id", "--no-renames",
                   "--no-abbrev", "--no-ext-diff", "--no-textconv", commit, "--", limit=remaining)
        remaining -= len(data)
        return {path: (old, new) for path, old, new in changed_entries(data, warnings)}

    try:
        onto, original, stopped = start["rebase"]
        originals = None
        for index in reversed(range(len(log) - 1)):
            sha, action = log[index]
            step = REBASE_STEP.match(action)
            if action.startswith(b"commit: "):
                # The agent may commit a resolution before --continue.
                continue
            if not step or step[1] in (b"start", b"abort", b"finish"):
                break
            if step[1] == b"continue":
                continue
            if step[1] != b"pick":
                raise Unavailable
            replay = patch_entries(sha)
            if index == len(log) - 2 and replay.keys() & set(start["conflicts"]):
                # The apply backend also labels the first resolution as
                # a pick. It is not part of the unplayed suffix.
                continue
            if originals is None:
                if (not stopped or not original or merge_base(start["head"], onto) != onto
                        or merge_base(original, stopped) != stopped):
                    raise Unavailable
                originals = git("rev-list", "--first-parent", "--max-count=129", original,
                                "^" + stopped, "--").decode().splitlines()
                if len(originals) > 128:
                    raise Unavailable
            while originals:
                source = patch_entries(originals.pop())
                if source.keys() != replay.keys():
                    continue
                try:
                    for path, (before, after) in replay.items():
                        old, new = source[path]
                        if (before, after) != (old, new):
                            check_merge(before, old, new, after, {}, deadline)
                except (OSError, Unavailable):
                    continue
                previous = log[index + 1][0]
                picks[previous, sha, sha] = replay
                break
            else:
                raise Unavailable
    except Unavailable:
        # An uncertain replay must not invalidate a later verified merge.
        warnings.add("Some inherited rebase changes could not be verified and may include replayed work.")
    return picks


def octopus_imports(paths, previous, sources, result, linked, action, warnings, deadline):
    # Git omits the original HEAD from a fast-forwardable octopus. Require
    # both the merge event and evidence that a parent contains that HEAD.
    if len(sources) > 16 or (result and not action.startswith((b"merge ", b"pull", b"commit (merge):"))):
        raise Unavailable
    # Pending MERGE_HEAD lists only incoming tips. HEAD is still the base.
    connected = result is None or previous in sources
    combined = paths.copy()
    touched = {}
    overlaps = set()
    remaining = 4 * MIB
    for tip in sources:
        if tip == previous:
            continue
        if time.monotonic() >= deadline:
            raise Unavailable
        common = merge_base(previous, tip)
        connected |= common == previous
        data = git("diff-tree", "-r", "-z", "--raw", "--no-commit-id", "--no-renames",
                   "--no-abbrev", "--no-ext-diff", "--no-textconv", common, tip, "--", limit=remaining)
        remaining -= len(data)
        for path, _, entry in changed_entries(data, warnings):
            if touched.setdefault(path, entry) != entry:
                # The final tree alone cannot attribute a choice between
                # competing parents. Keep the whole path for review.
                overlaps.add(path)
        branch = linked_history(linked, tip, action)
        if branch:
            combined.setdefault(tip, branch)
        combined[previous] = integrated_imports(combined, previous, tip, result, octopus=True)
    if not connected:
        raise Unavailable
    branch = combined[previous]
    return branch._replace(overlaps=branch.overlaps | overlaps)


def import_parents(start, head, log, pending, events, deadline, final, warnings, picks):
    # Walk forward, retaining the imports that led to each visited tip.
    # A checkout can leave a branch and later return to it via either a
    # fast-forward or a merge. Neither operation invalidates the history
    # of the branch being integrated, including a rebase that rewrote it.
    base = start["head"]
    paths = {base: BranchHistory(base, {})}
    parents = {}
    commits = sorted({sha for sha, _ in log})
    records = git("rev-list", "--parents", "--no-walk=unsorted", *commits, "--")
    for record in records.decode().splitlines():
        sha, *sources = record.split()
        parents[sha] = sources
    tips = {sha for sha, action in log[:-1] if action.startswith(REPOSITION)
            or action.endswith(b": Fast-forward") or b" (start): checkout " in action}
    tips.update(tip for sources in parents.values() if 2 <= len(sources) <= 16 for tip in sources)
    tips.update(pending)
    branches = branch_logs(events)
    linked = linked_histories(start, branches, tips, deadline)

    inherited = "rebase" in start
    rebasing = None
    fetched = set()
    for index in reversed(range(len(log) - 1)):
        sha, action = log[index]
        previous = log[index + 1][0]
        step = REBASE_STEP.match(action)
        if inherited:
            if step and step[1] == b"finish" and sha == previous:
                inherited = False
                continue
            if step and step[1] == b"abort" and sha == start["rebase"][1]:
                inherited = False
                paths.setdefault(sha, BranchHistory(sha, {}))
                continue
            if step and step[1] == b"start":
                inherited = False
            replay = previous, sha, sha
            if replay in picks and parents.get(sha) == [previous]:
                branch = paths[previous]
                paths[sha] = branch._replace(imports=branch.imports | {replay: ()})
                continue
        if step and step[1] == b"start":
            if rebasing:
                raise Unavailable
            # A subsequent fetch can overwrite FETCH_HEAD. The start
            # record names the actual destination, not a replayed commit.
            if action.startswith(b"pull ") or action.endswith(b" (start): checkout FETCH_HEAD"):
                fetched.add(sha)
            branch = linked_history(linked, sha, action)
            if branch:
                paths.setdefault(sha, branch)
            rebasing = index, sha
            continue
        if rebasing:
            begin, target = rebasing
            if step and step[1] == b"abort":
                paths.setdefault(sha, BranchHistory(sha, {}))
                rebasing = None
            elif step and step[1] == b"finish":
                # An unchanged interactive todo can emit adjacent start
                # and finish records at the original HEAD with no branch
                # update. Keep its known history only if HEAD never moved.
                if begin == index + 1 and log[begin + 1][0] == target == sha and sha in paths:
                    rebasing = None
                    continue
                topic, target = rebased_tip(action, target, sha, branches)
                if merge_base(sha, target) != target:
                    raise Unavailable
                paths.setdefault(topic, BranchHistory(topic, {}))
                paths[sha] = integrated_imports(paths, topic, target, sha, rebase=True)
                rebasing = None
            # Replayed commits can include work that predates the turn.
            # Keep the original topic history instead of treating each pick
            # as a new edit. Discard aborted attempts altogether.
            continue
        if step and step[1] in (b"abort", b"finish"):
            raise Unavailable

        if action.startswith(RESET):
            # A rewind brings in no commits. Soft and mixed resets leave
            # the worktree intact, often to recommit a squashed patch.
            # Keep the comparison history, including any earlier imports.
            if time.monotonic() >= deadline:
                raise Unavailable
            if sha == previous:
                continue
            if merge_base(previous, sha) == sha:
                if sha in paths and paths[sha] != paths[previous]:
                    # A reset can also undo an import. Reuse the earlier
                    # history when its affected paths were actually restored.
                    source = tree(previous, warnings)
                    restored = tree(sha, warnings)
                    if reset_checkout(restored, source, final, warnings) is restored:
                        continue
                paths[sha] = paths[previous]
                continue
        if action.startswith(REPOSITION):
            # A checkout selects a different starting tree. Its origin
            # still needs verification before it can replace the baseline.
            paths.setdefault(sha, linked_history(linked, sha, action) or BranchHistory(sha, {}))
            continue
        if re.fullmatch(rb"(?:pull|merge)(?: .*)?: Fast-forward", action):
            if merge_base(previous, sha) != previous:
                raise Unavailable
            if action.startswith((b"pull ", b"pull:", b"merge FETCH_HEAD:")):
                fetched.add(sha)
            if sha not in paths:
                paths[sha] = (linked_history(linked, sha, action)
                              or integrated_imports(paths, previous, sha, sha))
            continue
        if action.startswith(b"commit (amend):"):
            if commit_parents(sha) != commit_parents(previous):
                raise Unavailable
            paths[sha] = paths[previous]
            continue
        if sha in paths:
            continue
        sources = parents.get(sha)
        if not sources:
            raise Unavailable
        if (sources[0] == previous and 2 <= len(sources) <= 16
                and re.match(rb"^(?:pull(?: .*)?|merge FETCH_HEAD): Merge made by ", action)):
            # A pull merge creates a local commit. Only its incoming
            # parents prove what was fetched.
            fetched.update(sources[1:])
        if len(sources) > 2 or (len(sources) == 2 and sources[0] != previous):
            paths[sha] = octopus_imports(paths, previous, sources, sha, linked, action, warnings, deadline)
            continue
        if sources[0] != previous:
            raise Unavailable
        if len(sources) == 1:
            paths[sha] = paths[previous]
            continue

        incoming = sources[1]
        branch = linked_history(linked, incoming, action)
        if branch:
            paths.setdefault(incoming, branch)
        paths[sha] = integrated_imports(paths, previous, incoming, sha)

    if rebasing:
        begin, target = rebasing
        if merge_base(head, target) != target:
            raise Unavailable
        topic, result = unpaired_rebase(target, log[begin + 1][0], log[:begin], parents, head)
        paths.setdefault(topic, BranchHistory(topic, {}))
        paths[head] = integrated_imports(paths, topic, target, result, rebase=True)
    if head not in paths:
        raise Unavailable
    branch = paths[head]
    if len(pending) > 1:
        branch = octopus_imports(paths, head, pending, None, linked, b"", warnings, deadline)
    elif pending:
        incoming = pending[0]
        branch = linked_history(linked, incoming, b"")
        if branch:
            paths.setdefault(incoming, branch)
        branch = integrated_imports(paths, head, incoming, None)
    return branch, fetched


def turn_boundary(start, log):
    previous = start.get("reflog")
    current = [sha for sha, _ in log]
    if previous is None:
        # Opened mid-turn. Include activity back to the original checkout,
        # even if the agent later visited that same commit again.
        if len(current) >= 128 or start["head"] not in current:
            raise Unavailable
        return len(current) - 1 - current[::-1].index(start["head"])
    if not previous or previous[0] != start["head"]:
        raise Unavailable
    # The original window may no longer fit in the bounded reflog. Require
    # a unique overlap instead of guessing at a repeated checkout.
    matches = [i for i in range(len(current))
               if (len(current) == 128 or i + len(previous) == len(current))
               and len(current) - i >= min(len(previous), 8)
               and current[i:] == previous[:len(current) - i]]
    if len(matches) != 1:
        raise Unavailable
    return matches[0]


def turn_commits(start, log, boundary, shared):
    # --all includes linked-worktree HEADs and local branches. A branch
    # reflog can outlive its worktree, but deleting both removes that evidence.
    known = set(start.get("known", [])) | {start["head"]}
    # A project opened during the turn has no before snapshot. Its initial
    # clone still proves the source HEAD existed before the configured branch
    # was checked out, even when those two commits differ.
    initial = set()
    if "reflog" not in start and log[-1][1].startswith(b"clone: "):
        known.add(log[-1][0])
        # Other local-clone branches and tags have no clone reflog. Use only the
        # bounded IDs saved before handing the checkout to the agent.
        with contextlib.suppress(Unavailable):
            tips = git("config", "--local", "--no-includes", "--get",
                       "cairn.reviewInitialTips").decode("ascii", "replace").splitlines()
            initial.update(tip for tip in tips[:1024] if OID.fullmatch(tip))
    events = log[:boundary] + [(sha, action) for sha, action, _ in shared]
    local = {sha for sha, action in events
             if action.startswith((b"commit:", b"commit (", b"cherry-pick:", b"revert:"))
             or re.match(rb"^(?:pull|merge)(?: .*)?: Merge made by ", action)
             or re.match(rb"^(?:rebase|pull(?: .+?)?) \((?:pick|squash|fixup|reword)\):", action)}
    # Remote-tracking refs can also advance via a local push. Accept only
    # tips explicitly recorded by clone, fetch or pull.
    fetched = {sha for sha, action in history("--remotes", 512)
               if re.match(rb"^(?:clone|fetch|pull)(?: |:)", action)}
    # An explicit refspec can fetch directly into a local branch without
    # touching any remote-tracking ref. A local commit remains local even
    # if it later comes back through one of these fetches.
    fetched.update(sha for sha, action, selector in shared
                   if selector.startswith(b"refs/heads/") and action.startswith(b"fetch "))
    # Missing or malformed optional metadata cannot invalidate otherwise
    # verified imports. Unknown incoming commits retain the usual warning.
    with contextlib.suppress(Unavailable):
        fetched.update(fetch_heads())
    return local - known, known | fetched | initial


ImportedRange = collections.namedtuple("ImportedRange", "base tip")


def incoming_prefix(topic, tip, local, verified, checkout=False):
    # A branch merged into this checkout is not necessarily external. Stop
    # before the first local commit, even if the agent already pushed it.
    records = git("rev-list", "--parents", "--max-count=8193", tip, "^" + topic, "--")
    parents = {}
    for line in records.decode().splitlines():
        commit, *sources = line.split()
        parents[commit] = sources
    if len(parents) > 8192:
        raise Unavailable
    # Absence from the active reflogs is not evidence that a commit came
    # from upstream. Retain anything outside the verified histories too.
    unverified = set(git("rev-list", "--ignore-missing", "--max-count=8193", tip,
                         "--not", topic, *sorted(verified), "--").decode().splitlines())
    uncertain = bool(unverified - local)
    retained = unverified | (local & parents.keys())
    nested = []
    while retained:
        if tip not in retained:
            # A local commit can be pushed before another contributor
            # advances the same branch. Retain the local commit, then
            # consider the verified linear range after it separately.
            end = tip
            while tip not in retained:
                sources = parents.get(tip, ())
                if len(sources) != 1:
                    # Do not assume a retained second parent was imported.
                    raise Unavailable
                tip = sources[0]
            nested.append(ImportedRange(tip, end))
        retained.remove(tip)
        sources = parents[tip]
        if len(sources) == 2:
            # A local topic may already have merged upstream. Keep the
            # actual merge result so conflict resolutions remain observable.
            if sources[1] in parents:
                nested.append((sources[0], sources[1], tip))
        elif len(sources) != 1:
            raise Unavailable
        tip = sources[0]
    return tip if checkout or tip in parents else None, list(reversed(nested)), uncertain


def integration_conflicts(common, topic, full, merged, contents, deadline):
    # Do not hide a resolution made when integrating the topic back
    # into the original branch, even if it matches the upstream bytes.
    blocked = set()
    for path in common.keys() | topic.keys() | merged.keys() | full.keys():
        ours, ancestor = topic.get(path), common.get(path)
        theirs, actual = full.get(path), merged.get(path)
        if ours == ancestor and actual == theirs:
            continue
        if ours != ancestor and theirs != ancestor and actual != theirs:
            try:
                check_merge(ours, ancestor, theirs, actual, contents, deadline)
                continue
            except (OSError, Unavailable):
                pass
        blocked.add(path)
    return blocked


def range_step(operation, initial, conflicts, warnings):
    # Earlier import steps have moved the baseline up to the local work.
    # A mismatch at the start of this range means the path also contains
    # local edits. Do not silently attribute a subsequent rewrite upstream.
    before = tree(operation.base, warnings)
    after = tree(operation.tip, warnings)
    protected = conflicts | {path for path in before.keys() | after.keys()
                             if initial.get(path) != before.get(path)}
    return before, after, before, after, protected


def edited_upstream_moves(topic_head, tip, common, incoming, edited, warnings, deadline):
    # If the incoming branch edited a file before or after an exact move,
    # its endpoint blobs no longer match. Require a linear, bounded history
    # with a unique move and no reuse or competing endpoint match.
    exact, ambiguous = renames(common, incoming)
    sources = (common.keys() - incoming.keys()) & edited
    sources.difference_update(exact.values(), ambiguous)
    targets = incoming.keys() - common.keys() - exact.keys() - ambiguous
    if not sources or not targets:
        return {}
    try:
        _, moved = topic_patches(tip, topic_head, warnings, deadline)
    except Unavailable:
        return {}
    return {name: source for name, source in moved.items()
            if source in sources and name in targets}


def recorded_renames(topic_head, tip, moves, common, incoming, topic, merged, conflicts,
                     initial, warnings, deadline):
    # A topic edit can precede an exact rename in a separate commit. Its
    # final blob no longer identifies the source in the common tree.
    candidates = {path for path in (common.keys() & incoming.keys()) - topic.keys() - merged.keys()
                  if common[path] != incoming[path] and path not in conflicts}
    if not candidates or not topic.keys() - common.keys():
        return
    if moves is None:
        # A regular merge does not otherwise need to walk the topic.
        # Unavailable evidence leaves the original mixed path visible.
        try:
            _, moves = topic_patches(topic_head, tip, warnings, deadline)
        except Unavailable:
            return
    for target, source in moves.items():
        if (source not in candidates or target in common or target in incoming
                or target not in topic or target not in merged or target in conflicts):
            continue
        # Align the comparison with the name at turn start. apply_import
        # still has to verify the merged bytes, including any resolution.
        if target in initial and source not in initial:
            common[target] = common.pop(source)
            incoming[target] = incoming.pop(source)
        elif source in initial and target not in initial:
            topic[source] = topic.pop(target)
            merged[source] = merged.pop(target)


def import_steps(topic_head, tip, integrated, prefix, nested, conflicts, initial, final, warnings,
                 contents, deadline, moves):
    if not prefix and not nested:
        return
    topic = tree(topic_head, warnings)
    merged = tree(integrated, warnings) if integrated else final
    if prefix == tip:
        common = tree(merge_base(topic_head, tip), warnings)
        incoming = tree(prefix, warnings)
        if not integrated:
            merged = merged.copy()
        edited = {path for path in common.keys() & topic.keys() & initial.keys()
                  if topic[path] != common[path] and path not in merged and path not in conflicts}
        upstream = edited_upstream_moves(topic_head, tip, common, incoming, edited, warnings, deadline)
        for target, source in upstream.items():
            if target in initial or target in topic or target in conflicts:
                continue
            # Only translate a proven clean integration. Keep both paths
            # visible if a conflict or resolution changed the merged bytes.
            try:
                check_merge(topic[source], common[source], incoming[target], merged.get(target),
                            contents, deadline)
            except (OSError, Unavailable):
                continue
            for entries in (initial, common, topic):
                entries[target] = entries.pop(source)
        recorded_renames(topic_head, tip, moves, common, incoming, topic, merged, conflicts,
                         initial, warnings, deadline)
        yield common, incoming, topic, merged, conflicts
        return

    full = tree(tip, warnings)
    if nested:
        common = tree(merge_base(topic_head, tip), warnings)
        blocked = conflicts | integration_conflicts(common, topic, full, merged, contents, deadline)
    if prefix:
        # Compare to the imported prefix before local edits. Translate
        # only paths copied verbatim into the integration result.
        ancestor = tree(merge_base(topic_head, prefix), warnings)
        incoming = tree(prefix, warnings)
        protected = conflicts.copy()
        translated = merged.copy()
        for path in incoming.keys() | full.keys():
            if incoming.get(path) == full.get(path):
                continue
            if topic.get(path) != ancestor.get(path) or merged.get(path) != full.get(path):
                protected.add(path)
            elif path in incoming:
                translated[path] = incoming[path]
            else:
                translated.pop(path, None)
        yield ancestor, incoming, topic, translated, protected

    for operation in nested:
        if time.monotonic() >= deadline:
            raise Unavailable
        if isinstance(operation, ImportedRange):
            yield range_step(operation, initial, blocked, warnings)
            continue
        ours, theirs, result = operation
        yield (tree(merge_base(ours, theirs), warnings), tree(theirs, warnings),
               tree(ours, warnings), tree(result, warnings), blocked)


def merged_mode(topic, common, incoming):
    # Git tracks a single executable bit on regular files. It merges
    # independently of the blob, including when both sides set it alike.
    if not all(entry and entry[0] in ("100644", "100755") for entry in (topic, common, incoming)):
        raise Unavailable
    return incoming[0] if topic[0] == common[0] else topic[0]


def merge_entry(topic, common, incoming, contents):
    mode = merged_mode(topic, common, incoming)
    if topic[1] == common[1]:
        return [mode, incoming[1]], None
    if incoming[1] in (common[1], topic[1]):
        return [mode, topic[1]], None

    # Reproduce only straightforward textual merges. No checkout attributes,
    # merge drivers or object writes. A conflict exits nonzero, even when a
    # human later resolved it by choosing exactly the incoming file.
    with contextlib.ExitStack() as stack:
        inputs = []
        for blob in (topic, common, incoming):
            data = blob_bytes(blob, contents)
            if b"\0" in data:
                raise Unavailable
            fd = os.memfd_create("review")
            stack.callback(os.close, fd)
            if os.write(fd, data) != len(data):
                raise Unavailable
            inputs.append(fd)
        merged = git("merge-file", "--stdout", "--quiet",
                     *(f"/dev/fd/{fd}" for fd in inputs),
                     cwd="/", descriptors=tuple(inputs), limit=MAX_BLOB)
    return [mode, blob_id(topic[1], merged)], merged


def check_merge(ours, ancestor, theirs, actual, contents, deadline):
    if time.monotonic() >= deadline or not actual:
        raise Unavailable
    expected, _ = merge_entry(ours, ancestor, theirs, contents)
    if expected != actual:
        raise Unavailable


def join_moves(edits, candidates):
    # Work backwards from surviving destinations. Intermediate names must
    # be introduced and removed by exact moves, with only edits in between.
    # Reject the entire chain on a reused path or a missing link.
    moves = {}
    for destination in candidates:
        right = edits.get(destination)
        if not right or right[0][0] or not all(old and new for old, new in right[1:]):
            continue
        chain = [destination]
        while chain[-1] in candidates:
            source = candidates[chain[-1]]
            left = edits.get(source)
            if (not left or left[-1][1] or source in chain
                    or not all(old and new for old, new in left[1:-1])):
                break
            if not left[0][0]:
                chain.append(source)
                continue
            moves[destination] = source
            for name in reversed(chain):
                previous, _ = left.pop()
                following = edits.pop(name)
                renamed = following[0][1]
                if previous != renamed:
                    left.append((previous, renamed))
                left.extend(following[1:])
            break
    return moves


def topic_patches(topic, target, warnings, deadline):
    records = git("rev-list", "--topo-order", "--no-merges", "--parents", "--max-count=129",
                  topic, "^" + target, "--").decode().splitlines()
    commits = [record.split() for record in records]
    if len(commits) < 2:
        return {}, {}
    if len(commits) > 128:
        raise Unavailable

    edits = collections.defaultdict(list)
    candidates = {}
    linear = commits[0][0] == topic and all(
        newer[1:] == [older[0]] for newer, older in zip(commits, commits[1:])
    )
    remaining = 4 * MIB
    for commit, *_ in reversed(commits):
        if time.monotonic() >= deadline:
            raise Unavailable
        data = git("diff-tree", "-r", "-z", "--raw", "--no-commit-id", "--no-renames",
                   "--no-abbrev", "--no-ext-diff", "--no-textconv", commit, "--", limit=remaining)
        remaining -= len(data)
        changes = list(changed_entries(data, warnings))
        if linear:
            before = {path: old for path, old, _ in changes if old}
            after = {path: new for path, _, new in changes if new}
            moved, _ = renames(before, after)
            candidates.update(moved)
        for path, old, new in changes:
            edits[path].append((old, new))

    moves = {}
    if candidates and commits[-1][1:] == [merge_base(topic, target)]:
        moves = join_moves(edits, candidates)
    return edits, moves


def replay_conflicts(topic, target, warnings, deadline):
    # A later commit may revert or move an earlier conflicting edit. Even
    # accepting upstream at every stop can leave no "continue" reflog entry.
    # Check the original patches in order before excluding clean imports.
    edits, moves = topic_patches(topic, target, warnings, deadline)
    if not any(len(patches) > 1 for patches in edits.values()):
        return set(), moves

    # Single edits are already checked by apply_import. For repeated edits,
    # retain only one synthetic blob at a time and never write Git objects.
    incoming = tree(target, warnings)
    common = tree(merge_base(topic, target), warnings)
    upstream, _ = renames(common, incoming)
    upstream.update(edited_upstream_moves(topic, target, common, incoming, edits.keys(),
                                          warnings, deadline))
    moved = set(moves.values()) | moves.keys()
    destinations = {source: name for name, source in upstream.items()
                    if name not in edits and name not in moved and source not in moved}
    blocked = set()
    for path, patches in edits.items():
        if len(patches) < 2:
            continue
        current = incoming.get(path)
        # Replay against the incoming bytes at a verified destination.
        # A competing destination, delete or re-add is not equivalent.
        if (path in destinations and patches[0][0] == common[path]
                and all(old and new for old, new in patches)):
            current = incoming[destinations[path]]
        if current == patches[0][0]:
            continue
        transient = {}
        for old, new in patches:
            if time.monotonic() >= deadline:
                raise Unavailable
            if current == new:
                continue
            if current == old:
                current = new
                continue
            try:
                current, merged = merge_entry(current, old, new, transient)
            except (OSError, Unavailable):
                blocked.add(path)
                break
            if merged is not None:
                transient = {current[1]: base64.b64encode(merged).decode()}
    return blocked, moves


def reset_checkout(initial, checkout, final, warnings):
    # Git records the same reflog action for --soft, --mixed and --keep.
    # A local edit to one reset path is not evidence that the others moved.
    if initial == checkout:
        return initial
    applied = retained = False
    for path in initial.keys() | checkout.keys():
        before, target, actual = initial.get(path), checkout.get(path), final.get(path)
        if before == target:
            continue
        if actual == target:
            applied = True
        elif actual == before:
            retained = True

    if applied and not retained:
        return checkout
    if applied or not retained:
        warnings.add("Reset checkout could not be verified. Comparing with the original baseline.")
    return initial


def exclude_imports(view, initial, final, start, conflicts, warnings, contents, deadline):
    mixed = excluded = unverified = attributable = False
    remaining = 8 * MIB
    conflicts = conflicts | set(start["conflicts"])
    try:
        log = list(history())
        boundary = turn_boundary(start, log)
        # A stash or work carried across checkouts can change the turn diff
        # without touching the final branch. Accept uncommitted edits only
        # from a clean baseline with no HEAD movements. Otherwise require
        # a commit recorded at the current tip during this turn.
        if boundary == 0:
            attributable = view["head"] == start["head"] and not start["dirty"]
        else:
            tip, action = log[0]
            attributable = tip == view["head"] and action.startswith(
                (b"commit:", b"commit (", b"cherry-pick:", b"revert:")
            )
        pending = pending_merge_heads()
        reset_tips = {sha for sha, action in log[:boundary] if action.startswith(RESET)}
        if view["head"] == start["head"] and not pending and (not reset_tips or initial == final):
            return attributable
        shared = list(history("--all", 512, selectors=True))
        segment = log[:boundary + 1]
        picks = inherited_picks(start, segment, warnings, deadline)
        branch, fetched = import_parents(start, view["head"], segment, pending, shared,
                                         deadline, final, warnings, picks)
        operations = branch.imports
        if branch.overlaps:
            conflicts.update(branch.overlaps)
            mixed = True
        if not operations and not mixed and branch.checkout == start["head"]:
            return attributable
        local, verified = turn_commits(start, log, boundary, shared)
        verified.update(fetched)
        recorded = {}
        for topic, target in sorted(branch.rebases):
            blocked, recorded[topic, target] = replay_conflicts(topic, target, warnings, deadline)
            conflicts.update(blocked)
        if branch.checkout != start["head"]:
            # Switching to a divergent branch can remove files that existed
            # only on the previous branch. Compare from the verified starting
            # tree of the selected branch, carrying over the original dirty
            # paths. Any local or unverified suffix stays visible.
            prefix, nested, unverified = incoming_prefix(
                start["head"], branch.checkout, local, verified, checkout=True,
            )
            checkout = overlay(tree(prefix, warnings), start)
            if branch.checkout in reset_tips:
                checkout = reset_checkout(initial, checkout, final, warnings)
            if checkout != initial:
                initial.clear()
                initial.update(checkout)
                excluded = True
            operations = dict.fromkeys(nested, ()) | operations
        for operation, guards in operations.items():
            if time.monotonic() >= deadline:
                raise Unavailable
            protected = conflicts.copy()
            for ours, theirs, result in guards:
                if time.monotonic() >= deadline:
                    raise Unavailable
                protected.update(integration_conflicts(
                    tree(merge_base(ours, theirs), warnings), tree(ours, warnings),
                    tree(theirs, warnings), tree(result, warnings) if result else final, contents, deadline,
                ))
            if isinstance(operation, ImportedRange):
                steps = [range_step(operation, initial, protected, warnings)]
            elif operation in picks:
                patch = picks[operation]
                old = {path: left for path, (left, _) in patch.items() if left}
                new = {path: right for path, (_, right) in patch.items() if right}
                steps = [(old, new, old, new, protected)]
            else:
                topic_head, tip, integrated = operation
                prefix, nested, unknown = incoming_prefix(topic_head, tip, local, verified)
                unverified |= unknown
                steps = import_steps(topic_head, tip, integrated, prefix, nested,
                                     protected, initial, final, warnings, contents, deadline,
                                     recorded.get((topic_head, tip)))
            for common, incoming, topic, merged, blocked in steps:
                uncertain, removed, remaining = apply_import(
                    initial, common, incoming, topic, merged, blocked, contents, deadline, remaining,
                )
                mixed |= uncertain
                excluded |= removed
    except Unavailable:
        view["warnings"].append("Import history is incomplete. Some changes may be imports.")
    if unverified:
        view["warnings"].append("Kept changes from incoming commits whose origin could not be verified.")
    if excluded:
        view["warnings"].append(EXCLUDED_NOTICE)
    if mixed:
        view["warnings"].append("Mixed edits and conflict resolutions may include upstream lines.")
    return attributable


def renamed_entry(renamed, ancestor, edited):
    # Exact renames retain the object ID but can change the executable bit.
    # Other file types must still match exactly on the renamed side.
    if renamed == ancestor:
        return edited
    if renamed[1] != ancestor[1]:
        raise Unavailable
    return [merged_mode(renamed, ancestor, edited), edited[1]]


def align_renames(initial, common, incoming, topic, merged, conflicts):
    upstream, upstream_ambiguous = renames(common, incoming)
    local, local_ambiguous = renames(common, topic)
    # Identical blobs may have several possible destinations. No pairing
    # is needed for a path copied verbatim from upstream with no local
    # changes. Let apply_import carry that addition or deletion forward.
    uncertain = {
        path for path in upstream_ambiguous | local_ambiguous
        if path in conflicts or initial.get(path) != common.get(path)
        or topic.get(path) != common.get(path) or merged.get(path) != incoming.get(path)
    }
    handled = set()
    excluded = False

    # An upstream rename can carry a topic edit to a new name. Move only
    # the starting bytes, preserving any edits made during the turn.
    for target, source in upstream.items():
        if (source in conflicts or target in conflicts or source in uncertain or target in uncertain
                or source not in initial or source not in topic or target in topic or target in initial
                or source in merged):
            uncertain.update((source, target))
            continue
        try:
            if merged.get(target) != renamed_entry(incoming[target], common[source], topic[source]):
                raise Unavailable
            initial[target] = renamed_entry(incoming[target], common[source], initial[source])
        except Unavailable:
            uncertain.update((source, target))
            continue
        del initial[source]
        handled.update((source, target))
        excluded = True

    # Conversely, Git can apply an upstream edit at the topic's new name.
    # Preserve the rename itself if it happened after the turn started.
    for target, source in local.items():
        if incoming.get(source) == common[source]:
            continue
        original = target if target in initial else source
        if (source in conflicts or target in conflicts or source in uncertain or target in uncertain
                or source not in incoming or target in incoming or source in merged
                or (source in initial and target in initial) or original not in initial):
            uncertain.update((source, target))
            continue
        try:
            if merged.get(target) != renamed_entry(topic[target], common[source], incoming[source]):
                raise Unavailable
            initial[original] = renamed_entry(initial[original], common[source], incoming[source])
        except Unavailable:
            uncertain.update((source, target))
            continue
        handled.update((source, target))
        excluded = True
    return handled, uncertain, excluded


def apply_import(initial, common, incoming, topic, merged, conflicts, contents, deadline, remaining):
    handled, uncertain, excluded = align_renames(initial, common, incoming, topic, merged, conflicts)
    mixed = False
    for path in sorted(common.keys() | incoming.keys()):
        ancestor, theirs = common.get(path), incoming.get(path)
        if ancestor == theirs or path in handled:
            continue
        before, ours, actual = initial.get(path), topic.get(path), merged.get(path)
        if path in conflicts or path in uncertain:
            mixed = True
            continue
        # Two parents can share the same import from an earlier fork.
        if ours == ancestor and before == actual == theirs:
            continue

        try:
            if ours != ancestor:
                if before != ours and actual == theirs:
                    raise Unavailable
                check_merge(ours, ancestor, theirs, actual, contents, deadline)
            elif actual != theirs:
                raise Unavailable

            if before == ours:
                baseline = actual
            elif before == ancestor:
                baseline = theirs
            else:
                # The topic had edits both before and during the turn. Replay
                # only the verified upstream changes onto the starting bytes.
                # This transient comparison blob never enters Git's object store.
                if time.monotonic() >= deadline:
                    raise Unavailable
                baseline, adjusted = merge_entry(before, ancestor, theirs, contents)
                oid = baseline[1]
                if adjusted is not None and oid not in contents:
                    remaining -= len(adjusted)
                    if remaining < 0:
                        raise Unavailable
                    contents[oid] = base64.b64encode(adjusted).decode()
        except (OSError, Unavailable):
            mixed = True
            continue

        if baseline:
            initial[path] = baseline
        else:
            initial.pop(path, None)
        excluded = True
    return mixed, excluded, remaining


def result(head, base=None):
    return dict(head=head, base=base, files=[], warnings=[])


def branch_base(head, branch):
    if not branch:
        branch = "HEAD"
    ref = "refs/remotes/origin/" + branch
    git("check-ref-format", ref)
    target = resolve(ref)
    if not target:
        raise Unavailable
    return merge_base(head, target)


def revision(head, committed, checkout, branch, deadline, kind, warnings):
    view = result(head)
    view["kind"] = kind
    omissions = warnings.copy()
    try:
        base = branch_base(head, branch) if kind == "branch" else resolve(head + "^1")
        parent = tree(base, omissions)
        view["base"] = base
        render(view, parent, committed, {}, 150 * 1024, deadline, checkout=checkout)
    except Unavailable:
        if kind == "branch":
            view["warnings"].append("Origin branch or unique merge base unavailable locally. Check shallow history.")
        else:
            view["warnings"].append("First parent unavailable locally. This may be a root or a shallow checkout.")
    view["warnings"].extend(sorted(omissions))
    return view


def after(root, key, digest, branch, deadline):
    head = resolve("HEAD")
    warnings = set()
    committed = tree(head, warnings)
    current = worktree(head, committed, warnings.copy())
    final = overlay(committed, current)
    conflicts = set(current["conflicts"])
    skipped = set(current["skipped"])
    local = result(head, head)
    local["kind"] = "local"
    if skipped:
        local["warnings"].append("Some sparse, unreadable or oversized paths were omitted.")
    if conflicts:
        local["warnings"].append("The index contains unresolved conflicts.")
    if resolve("rebase-merge/onto") or resolve("rebase-apply/onto"):
        local["warnings"].append("Rebase in progress. Files may be absent until later commits replay.")

    view = result(head)
    attributable = False
    view["warnings"].extend(local["warnings"])
    local["warnings"].extend(current["warnings"])
    omissions = set(current["warnings"])
    try:
        if digest == "opened" or digest.startswith("opened:"):
            base = opened_seed(digest, branch)
            start = dict(head=base, dirty={}, contents={}, skipped=[], conflicts=[])
            view["warnings"].append(OPENED_NOTICE)
        else:
            start = load(root, key, digest)
        omissions.update(start.get("warnings", []))
        starting_tree = committed if start["head"] == head else tree(start["head"], omissions)
        initial = overlay(starting_tree, start)
        view["base"] = start["head"]
        if start["skipped"]:
            view["warnings"].append("Some paths could not be read at turn start.")
        if start["conflicts"]:
            view["warnings"].append("The turn began with unresolved conflicts.")
        if possibly_unignored(initial, final, current["untracked"]):
            view["warnings"].append("Ignore rules changed. Some untracked files may predate the turn.")
        contents = start["contents"] | current["contents"]
        attributable = exclude_imports(
            view, initial, final, start, conflicts, omissions, contents, deadline,
        )
        # Keep inherited conflicts in the local view. A turn must either
        # change the file or introduce a different set of unmerged stages.
        prior = start["conflicts"]
        changed_conflicts = {
            path for path in conflicts
            if path not in prior or initial.get(path) != final.get(path)
            or (isinstance(prior, dict) and prior[path] != current["conflicts"][path])
        }
        hidden = hidden_untracked(start, committed, final)
        if hidden:
            view["warnings"].append("Some previously untracked paths are now ignored or inaccessible.")
        render(view, initial, final, contents, 550 * 1024,
               deadline, skipped | set(start["skipped"]) | hidden, changed_conflicts,
               set(start.get("binary", ())) | set(current["binary"]))
    except (OSError, Unavailable):
        view["warnings"].append("Turn baseline missing or unverifiable. No turn comparison is available.")

    view["warnings"].extend(sorted(omissions))
    render(local, committed, final, current["contents"], 150 * 1024, deadline, skipped, conflicts,
           set(current["binary"]))
    view["comparisons"] = [local, revision(head, committed, final, branch, deadline, "branch", warnings),
                           revision(head, committed, final, branch, deadline, "commit", warnings)]
    # Match the checked-out branch locally. Neither its name nor a remote
    # URL is needed by the manager. A read-only checkout is not evidence.
    # Unverified imports can leave files in the review even on a checkout
    # without local edits. Require a clean comparison for automatic linking.
    verified = set(view["warnings"]).issubset({OPENED_NOTICE, EXCLUDED_NOTICE})
    if attributable and verified and view["files"] and view.get("base"):
        with contextlib.suppress(OSError, Unavailable):
            attached = git("symbolic-ref", "-q", "HEAD", status=(0, 1)).strip()
            if attached.startswith(b"refs/heads/"):
                name = attached.removeprefix(b"refs/heads/")
                if name and name != branch.encode():
                    view["branchFingerprint"] = hashlib.sha256(name).hexdigest()
    if resolve("HEAD") != head:
        raise Unavailable
    return view


def expire(root, current):
    cutoff = time.time() - 86400
    with os.scandir(root) as entries:
        for index, entry in enumerate(entries):
            if index >= 1024:
                break
            if (entry.name != current and entry.name.endswith(".snapshot")
                    and KEY.fullmatch(entry.name.removesuffix(".snapshot"))):
                with contextlib.suppress(OSError):
                    info = entry.stat(follow_symlinks=False)
                    if stat.S_ISREG(info.st_mode) and info.st_mtime < cutoff:
                        os.unlink(entry.name, dir_fd=root)


def main():
    phase, key, *options = sys.argv[1:]
    if phase not in ("before", "after", "progress") or not KEY.fullmatch(key):
        raise Unavailable
    deadline = time.monotonic() + 8
    key += ".snapshot"
    git_info = os.stat(".git", follow_symlinks=False)
    if not (stat.S_ISDIR(git_info.st_mode) or stat.S_ISREG(git_info.st_mode)):
        raise Unavailable
    home = os.environ.get("HOME", "")
    if not os.path.isabs(home) or os.path.commonpath([os.path.realpath(home), os.getcwd()]) == os.getcwd():
        raise Unavailable
    with directory("/", home.split("/")[1:]) as parent:
        with contextlib.suppress(FileExistsError):
            os.mkdir(".cairn-review", mode=0o700, dir_fd=parent)
        root = os.open(".cairn-review", DIR, dir_fd=parent)
    try:
        info = os.fstat(root)
        if info.st_uid != os.getuid() or info.st_mode & 0o077:
            raise Unavailable
        if phase == "before":
            expire(root, key)
            before(root, key, options[0] if options else "")
            return
        digest = options[0] if options else ""
        branch = options[1] if len(options) > 1 else ""
        data = encode(after(root, key, digest, branch, deadline))
        if len(data) >= MIB:
            raise Unavailable
        sys.stdout.buffer.write(data + b"\n")
    finally:
        os.close(root)


def timeout(*_):
    raise TimedOut


if __name__ == "__main__":
    signal.signal(signal.SIGALRM, timeout)
    signal.alarm(12)
    soft, hard = resource.getrlimit(resource.RLIMIT_AS)
    if soft == resource.RLIM_INFINITY or soft > 512 * MIB:
        resource.setrlimit(resource.RLIMIT_AS, (512 * MIB, hard))
    try:
        main()
    except (Unavailable, TimedOut, OSError, UnicodeError, ValueError, MemoryError) as error:
        if sys.argv[1:2] not in (["after"], ["progress"]):
            sys.exit(1)
        unavailable = result(None)
        unavailable["comparisons"] = []
        if isinstance(error, InventoryLimit):
            warning = "Too many paths or too much Git listing data for a review."
        elif isinstance(error, TimedOut):
            warning = "Review capture exceeded the time limit."
        else:
            warning = "Review unavailable. Check the checkout, local Git objects and capture limits."
        unavailable["warnings"].append(warning)
        print(json.dumps(unavailable))

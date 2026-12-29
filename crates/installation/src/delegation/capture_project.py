"""Runs as the parent workload inside its admitted environment."""
import base64
import contextlib
import fcntl
import hashlib
import os
import re
import stat
import subprocess
import sys
import zipfile


MAX_BYTES = 128 * 1024 * 1024
MAX_FILES = 20_000
MAX_DIRECTORIES = 20_000
MAX_GIT_OUTPUT = 4 * 1024 * 1024
BLOCK = 65536
DIR = os.O_DIRECTORY | os.O_NOFOLLOW
GIT_ENV = {
    "PATH": "/usr/bin:/bin",
    "LC_ALL": "C",
    "GIT_CONFIG_NOSYSTEM": "1",
    "GIT_CONFIG_GLOBAL": "/dev/null",
    "GIT_CONFIG_COUNT": "2",
    "GIT_CONFIG_KEY_0": "core.fsmonitor",
    "GIT_CONFIG_VALUE_0": "false",
    "GIT_CONFIG_KEY_1": "core.hooksPath",
    "GIT_CONFIG_VALUE_1": "/dev/null",
    "GIT_OPTIONAL_LOCKS": "0",
    "GIT_NO_REPLACE_OBJECTS": "1",
    "GIT_GRAFT_FILE": "/dev/null",
    "GIT_NO_LAZY_FETCH": "1",
    "GIT_ALLOW_PROTOCOL": "",
    "GIT_TERMINAL_PROMPT": "0",
}


class Refused(Exception):
    pass


def fail(code):
    raise Refused(code)


def git_args(args):
    return ["/usr/bin/git", "--git-dir=.git", "--work-tree=.", *args]


def git(args):
    with subprocess.Popen(
        git_args(args), env=GIT_ENV, stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
    ) as child:
        result = child.stdout.read(MAX_GIT_OUTPUT + 1)
        if len(result) > MAX_GIT_OUTPUT:
            child.kill()
            fail(28)
        if child.wait() != 0:
            fail(22)
        return result


def entries(raw):
    return raw.removesuffix(b"\0").split(b"\0") if raw else []


def metadata(st):
    return st.st_dev, st.st_ino, st.st_mode, st.st_size, st.st_mtime_ns, st.st_ctime_ns


@contextlib.contextmanager
def directory(root, components):
    fd = os.dup(root)
    try:
        for component in components:
            nested = os.open(component, DIR, dir_fd=fd)
            os.close(fd)
            fd = nested
        yield fd
    finally:
        os.close(fd)


# Keep these path rules in sync with the private decoder.
PRIVATE_COMPONENTS = frozenset({
    b".git", b".codex", b".claude", b".agents", b".config", b".ssh",
    b".gnupg", b".aws", b".cache", b".local", b"node_modules", b".git-credentials",
    b".netrc", b".npmrc", b".pypirc", b".env", b".gitconfig", b".opencode",
    b".gemini", b".antigravity", b".acp", b".kiro", b".vibe",
    b".kube", b".docker", b".gcloud", b".secrets",
    b".password-store",
})
ENV_TEMPLATES = frozenset({b".env.example", b".env.sample", b".env.template"})


def allowed(path):
    return not any(
        part in PRIVATE_COMPONENTS or (part.startswith(b".env.") and part not in ENV_TEMPLATES)
        for part in path.lower().split(b"/")
    )


def relative(path):
    if (len(path) > 1024 or any(p in (b"", b".", b"..") for p in path.split(b"/"))
            or b"\\" in path or b"\0" in path):
        fail(23)
    try:
        return path.decode("utf-8")
    except UnicodeError:
        fail(23)


def link_target(target):
    try:
        target.decode("utf-8")
    except UnicodeError:
        fail(23)
    if target.startswith(b"/") or b"\\" in target or len(target) > 1024:
        fail(23)
    if b".." in target.split(b"/") or not allowed(target):
        fail(23)
    return target


class Snapshot:
    def __init__(self, archive):
        self.archive = archive
        self.remaining = MAX_BYTES
        self.directories = {b""}

    def write(self, entry, source, expected=None):
        with self.archive.open(entry, "w") as out:
            count = 0
            while chunk := source.read(BLOCK):
                self.remaining -= len(chunk)
                if self.remaining < 0:
                    fail(21)
                out.write(chunk)
                count += len(chunk)
            if expected is not None and count != expected:
                fail(24)

    def file(self, root, path):
        name = relative(path)
        parts = path.split(b"/")
        with contextlib.ExitStack() as stack:
            try:
                parent = stack.enter_context(directory(root, parts[:-1]))
                info = os.stat(parts[-1], dir_fd=parent, follow_symlinks=False)
            except (FileNotFoundError, NotADirectoryError):
                return None
            if stat.S_ISDIR(info.st_mode):
                return None
            ancestor = path
            while b"/" in ancestor:
                ancestor = ancestor.rsplit(b"/", 1)[0]
                self.directories.add(ancestor)
                if len(self.directories) > MAX_DIRECTORIES:
                    fail(29)
            entry = zipfile.ZipInfo("files/" + name)
            if stat.S_ISLNK(info.st_mode):
                target = link_target(os.readlink(parts[-1], dir_fd=parent))
                entry.external_attr = (stat.S_IFLNK | 0o777) << 16
                self.archive.writestr(entry, target)
                self.remaining -= len(target)
            elif stat.S_ISREG(info.st_mode) and info.st_nlink == 1:
                if info.st_size > self.remaining:
                    fail(21)
                flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK
                with os.fdopen(os.open(parts[-1], flags, dir_fd=parent), "rb") as source:
                    if metadata(os.fstat(source.fileno())) != metadata(info):
                        fail(24)
                    executable = bool(info.st_mode & stat.S_IXUSR)
                    entry.external_attr = (stat.S_IFREG | (0o755 if executable else 0o644)) << 16
                    self.write(entry, source, info.st_size)
            else:
                fail(23)
            if self.remaining < 0:
                fail(21)
            if metadata(os.stat(parts[-1], dir_fd=parent, follow_symlinks=False)) != metadata(info):
                fail(24)
            return metadata(info)


def verify_file(root, path):
    parts = path.split(b"/")
    try:
        with directory(root, parts[:-1]) as parent:
            info = os.stat(parts[-1], dir_fd=parent, follow_symlinks=False)
            return None if stat.S_ISDIR(info.st_mode) else metadata(info)
    except (FileNotFoundError, NotADirectoryError):
        return None


def resolved_index(head):
    if any(record.startswith(b"S ") for record in entries(git(["ls-files", "-t", "-z"]))):
        fail(22)
    # A stage record has no intent-to-add bit. Git's two raw diff views differ
    # when an index entry is an intent, even for an empty working file.
    diff = ["diff", "--cached", "--raw", "--no-ext-diff", "--no-renames", "-z"]
    revision = [head.decode("ascii"), "--"]
    visible = git([*diff, "--ita-visible-in-index", *revision])
    invisible = git([*diff, "--ita-invisible-in-index", *revision])
    if visible != invisible:
        fail(26)
    return git(["ls-files", "--stage", "-z"])


def refuses_extras(paths):
    # A leading ./ makes every filename literal to Git, including names
    # beginning with colon. We only need the exit code, so stdout cannot
    # fill its pipe while Git is still consuming the selection.
    selected = b"".join(b"./" + path + b"\0" for path in sorted(paths))
    ignored = subprocess.run(
        git_args(["check-ignore", "--no-index", "-z", "--stdin"]),
        env=GIT_ENV, input=selected, stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL, check=False,
    )
    return ignored.returncode != 1


def shallow_roots(head):
    # Other fetched branches are private. Only preserve boundaries reached by
    # the exact revision sent to pack-objects. Never fetch from workload config.
    if git(["rev-parse", "--is-shallow-repository"]).strip() == b"false":
        return b""
    with os.fdopen(os.open(".git/shallow", os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as f:
        if not stat.S_ISREG(os.fstat(f.fileno()).st_mode):
            fail(22)
        data = f.read(MAX_GIT_OUTPUT + 1)
    if len(data) > MAX_GIT_OUTPUT:
        fail(28)
    boundaries = set(data.splitlines())
    roots = git(["rev-list", "--max-parents=0", head.decode("ascii"), "--"])
    return b"".join(sha + b"\n" for sha in roots.splitlines() if sha in boundaries)


def capture(root, destination, selected):
    if git(["rev-parse", "--git-common-dir"]).strip() != b".git":
        fail(22)
    head = git(["rev-parse", "--verify", "HEAD^{commit}"]).strip()
    if not re.fullmatch(rb"(?:[a-f0-9]{40}|[a-f0-9]{64})", head):
        fail(22)
    shallow = shallow_roots(head)
    index = resolved_index(head)
    paths = set()
    objects = {head}
    kept = []
    for record in entries(index):
        details, path = record.split(b"\t", 1)
        mode, digest, stage = details.split(b" ")
        if mode not in (b"100644", b"100755", b"120000") or stage != b"0":
            fail(22)
        if not allowed(path):
            continue
        relative(path)
        paths.add(path)
        objects.add(digest)
        kept.append(record)
    # The child retains committed index entries for reserved paths without
    # writing their working files. An indexed file cannot replace their directory.
    head_paths = git(["ls-tree", "-r", "-z", "--full-tree", "--name-only", head.decode("ascii"), "--"])
    for reserved in entries(head_paths):
        if allowed(reserved):
            continue
        while b"/" in reserved:
            reserved = reserved.rsplit(b"/", 1)[0]
            if reserved in paths:
                fail(30)

    extras = set(selected)
    for path in extras:
        relative(path)
        if not allowed(path) or path in paths:
            fail(23)
    if extras and refuses_extras(extras):
        fail(23)
    files = paths | extras
    if len(files) > MAX_FILES:
        fail(21)

    with os.fdopen(os.open(destination, os.O_CREAT | os.O_EXCL | os.O_RDWR, 0o600), "w+b") as output:
        with zipfile.ZipFile(output, "w", allowZip64=False) as archive:
            snapshot = Snapshot(archive)
            archive.writestr("head", head)
            staged = b"\0".join(kept) + b"\0" if kept else b""
            archive.writestr("index", staged)
            if shallow:
                archive.writestr("shallow", shallow)
            snapshot.remaining -= len(head) + len(staged) + len(shallow)
            # Revision and staged objects only. Never copy refs, reflogs,
            # alternates, hooks, configs, or the Git object store directory.
            with subprocess.Popen(
                ["/usr/bin/git", "--git-dir=.git", "pack-objects", "--revs",
                 "--stdout", "--delta-base-offset", "--threads=2"],
                env=GIT_ENV, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL,
            ) as child:
                # pack-objects consumes all revisions before producing its pack.
                child.stdin.write(b"\n".join(sorted(objects)) + b"\n")
                child.stdin.close()
                try:
                    snapshot.write("history.pack", child.stdout)
                except BaseException:
                    child.kill()
                    raise
                if child.wait() != 0:
                    fail(22)
            observed = {path: snapshot.file(root, path) for path in sorted(files)}
            if any(observed[path] is None for path in extras):
                fail(23)
            if git(["rev-parse", "--verify", "HEAD^{commit}"]).strip() != head:
                fail(24)
            if resolved_index(head) != index or shallow_roots(head) != shallow:
                fail(24)
            # Ignore rules can change independently of the Git index. Verify
            # them after collection and before comparing captured file metadata.
            if extras and refuses_extras(extras):
                fail(24)
            if any(verify_file(root, path) != info for path, info in observed.items()):
                fail(24)
        if output.tell() > MAX_BYTES:
            fail(21)
        output.seek(0)
        checksum = hashlib.sha256()
        while chunk := output.read(BLOCK):
            checksum.update(chunk)
        print(checksum.hexdigest())


@contextlib.contextmanager
def capture_fence(destination):
    # The marker survives cleanup until the parent environment is retired.
    # A late job cannot publish after cleanup has acquired and closed the lock.
    flags = os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW | os.O_NONBLOCK
    with os.fdopen(os.open(destination + ".lock", flags, 0o600), "r+b", buffering=0) as fence:
        metadata = os.fstat(fence.fileno())
        if not stat.S_ISREG(metadata.st_mode) or metadata.st_nlink != 1:
            fail(25)
        fcntl.flock(fence.fileno(), fcntl.LOCK_EX)
        yield fence


def close_capture(destination):
    with capture_fence(destination) as fence:
        fence.write(b"closed")
        with contextlib.suppress(FileNotFoundError):
            os.unlink(destination)


def main():
    if len(sys.argv) == 3 and sys.argv[1] == "--close":
        close_capture(sys.argv[2])
        return
    source, destination, selection = sys.argv[1:]
    with capture_fence(destination) as fence:
        if fence.read(1):
            fail(27)
        root = os.open("/", DIR)
        try:
            with directory(root, source.split("/")[1:]) as project:
                os.fchdir(project)
                if not stat.S_ISDIR(os.stat(".git", follow_symlinks=False).st_mode):
                    fail(22)
                paths = base64.b64decode(selection, validate=True)
                capture(project, destination, paths.split(b"\0") if paths else [])
        finally:
            os.close(root)


if __name__ == "__main__":
    try:
        main()
    except Refused as error:
        sys.exit(error.args[0])
    except (OSError, ValueError, UnicodeError, zipfile.LargeZipFile):
        sys.exit(25)

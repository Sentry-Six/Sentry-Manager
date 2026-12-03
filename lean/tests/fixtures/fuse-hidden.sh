#!/usr/bin/env bash
# Ubuntu, without sudo. From lean/, for example:
# bash tests/fixtures/fuse-hidden.sh cargo test --lib -- fuse_hidden_tests:: --ignored --test-threads=1
# S6_FUSE_FALLBACK=1 disables native no-replace rename. S6_FUSE_RAW_LINKS=1
# exposes the backing link count even on entries libfuse marks hidden.
set -euo pipefail
work=$(mktemp -d /tmp/s6-test-fuse.XXXXXXXX)
cleanup() {
    if findmnt -rn -M "$work/share" >/dev/null; then fusermount3 -u "$work/share" || return; fi
    if [[ "$work" == /tmp/s6-test-fuse.* ]]; then rm -rf -- "$work"; fi
}
trap cleanup EXIT
mkdir "$work"/{upper,share,pkg}
(
  cd "$work"
  apt-get -qq -o Acquire::Retries=1 -o Acquire::http::Timeout=10 download libfuse3-dev
  dpkg-deb -x ./*.deb pkg
)
example="$work/pkg/usr/share/doc/libfuse3-dev/examples"
# The packaged example refuses all flagged renames. Forward NOREPLACE to
# the backing kernel for the shfs H case; the unmodified mode tests fallback.
python3 - "$example/passthrough.c" "$work/fs.c" <<'PY'
from pathlib import Path
import sys
s=Path(sys.argv[1]).read_text()
a="if (flags)\n\t\treturn -EINVAL;"
b='if (flags && getenv("S6_FUSE_FALLBACK")) return -EINVAL;\n\tif (flags) return renameat2(AT_FDCWD, from, AT_FDCWD, to, flags) < 0 ? -errno : 0;'
assert s.count(a)==1
getattr="res = lstat(path, stbuf);"
assert s.count(getattr)==1
s=s.replace(getattr, getattr+'''
    const char *name = strrchr(path, '/');
    if (res == 0 && name && !strncmp(name+1, ".fuse_hidden", 12) && getenv("S6_FUSE_RAW_LINKS"))
        stbuf->st_nlink++; /* undo the hidden-node adjustment in libfuse's getattr */
''')
Path(sys.argv[2]).write_text("#include <stdlib.h>\n"+s.replace(a,b).replace('#define _GNU_SOURCE',''))
PY
gcc -D_GNU_SOURCE -DHAVE_SETXATTR -DHAVE_UTIMENSAT -I"$example" -I"$work/pkg/usr/include/fuse3" "$work/fs.c" -l:libfuse3.so.3 -o "$work/passthrough"
# A subtype exercises the application's real mountinfo dispatch (e.g. fuse.shfs).
"$work/passthrough" -o "modules=subdir,subdir=$work/upper${S6_FUSE_SUBTYPE:+,subtype=$S6_FUSE_SUBTYPE}" "$work/share"
mountpoint -q "$work/share"
findmnt -n -o FSTYPE -T "$work/share"
export S6_TEST_FUSE_SHARE="$work/share" S6_TEST_FUSE_BACKING="$work/upper"
"$@"

#!/bin/sh
# Build from the committed tree so local configuration cannot enter the archives.
set -eu
cd "$(git rev-parse --show-toplevel)"
commit=$(git rev-parse HEAD)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
git archive --prefix=matrix-stack/ "$commit" > "$work/source.tar"
tar -xf "$work/source.tar" -C "$work"
src=$work/matrix-stack
arch=$(uname -m)
test "$(uname -s)" = Linux
package=matrixctl-linux-$arch
cargo build --release --locked --manifest-path "$src/Cargo.toml" --target-dir "$work/target"
mkdir -p dist "$work/$package"
install -m755 "$work/target/release/matrixctl" "$work/$package/matrixctl"
for file in README.md LICENSE smoke.py group_smoke.py requirements-test.txt; do
    cp "$src/$file" "$work/$package/"
done
"$work/$package/matrixctl" --version
tar -czf "$work/$package.tar.gz" -C "$work" "$package"
gzip -n -c "$work/source.tar" > "$work/matrix-stack.tar.gz"
install -m755 "$work/$package/matrixctl" dist/matrixctl
cp "$work/$package.tar.gz" dist/
cp "$work/matrix-stack.tar.gz" .
sha256sum dist/matrixctl "dist/$package.tar.gz" matrix-stack.tar.gz >dist/SHA256SUMS
printf 'Packaged commit %s\n' "$commit"

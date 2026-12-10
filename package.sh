#!/bin/sh
set -eu
cd "$(dirname "$0")"
cargo build --release --locked
python3 - <<'PACKAGE'
import gzip, hashlib, io, json, platform, tarfile, tomllib
from pathlib import Path
crate=tomllib.loads(Path('Cargo.toml').read_text())['package']
name=crate['name'].removeprefix('magicmtn-provider-')
exe=Path('target/release')/crate['name']
os={'Darwin':'macos','Linux':'linux','Windows':'windows'}[platform.system()]
arch={'arm64':'aarch64','aarch64':'aarch64','x86_64':'x86_64','AMD64':'x86_64'}[platform.machine()]
manifest={'name':name,'version':crate['version'],'protocol_version':crate['metadata']['magicmtn']['protocol-version'],'os':os,'arch':arch,'sha256':hashlib.sha256(exe.read_bytes()).hexdigest()}
Path('dist').mkdir(exist_ok=True)
output=Path('dist')/f"{name}-{crate['version']}-{os}-{arch}.tar.gz"
with output.open('wb') as raw, gzip.GzipFile(filename='', mode='wb', fileobj=raw, mtime=0) as compressed, tarfile.open(fileobj=compressed, mode='w', format=tarfile.USTAR_FORMAT) as archive:
    for filename, data, mode in [('package.json', json.dumps(manifest).encode(), 0o644),
                                 ('provider', exe.read_bytes(), 0o755),
                                 ('LICENSE', Path('LICENSE').read_bytes(), 0o644)]:
        info=tarfile.TarInfo(filename); info.size=len(data); info.mode=mode
        archive.addfile(info,io.BytesIO(data))
print(output)
PACKAGE

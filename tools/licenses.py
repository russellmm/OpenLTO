"""Collects the licenses of everything that's built into OpenLTO, for the packages and the downloads.

    python tools/licenses.py x86_64-pc-windows-msvc out.txt

Stops if a library has no license, so that none is missed.
"""
import json, pathlib, re, subprocess, sys

target, out = sys.argv[1:3]
here = pathlib.Path(__file__).resolve().parent.parent
run = lambda *a: subprocess.run(a, cwd=here, check=True, capture_output=True, encoding='utf-8').stdout

# What ends up in the programs, without what's only needed to build or test them.
tree = run('cargo', 'tree', '--locked', '-p', 'openlto-app', '-p', 'openlto-cli', '-e', 'normal', '--target', target, '--prefix', 'none', '-f', '{p}')
used = {tuple(line.split()[:2]) for line in tree.splitlines() if line.strip()}
all_of_them = json.loads(run('cargo', 'metadata', '--locked', '--format-version', '1', '--filter-platform', target))['packages']
libraries = [p for p in all_of_them if (p['name'], 'v' + p['version']) in used and p['source']]

NAMES = re.compile(r'^(licen[sc]e|copying|notice|unlicense|copyright)', re.I)

def texts(p):
    folder = pathlib.Path(p['manifest_path']).parent
    files = [f for f in folder.iterdir() if f.is_file() and NAMES.match(f.name)]
    files += [f for d in folder.iterdir() if d.is_dir() and re.match(r'licen[sc]es?$', d.name, re.I) for f in d.rglob('*') if f.is_file()]
    return [f.read_text('utf-8', 'replace').replace('\r\n', '\n').strip() for f in sorted(files)]

MIT = """MIT License

Copyright (c) {who}

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE."""

WEBVIEW = """Copyright (C) Microsoft Corporation. All rights reserved.

Redistribution and use in source and binary forms, with or without modification, are permitted provided that the following conditions are met:

   * Redistributions of source code must retain the above copyright notice, this list of conditions and the following disclaimer.
   * Redistributions in binary form must reproduce the above copyright notice, this list of conditions and the following disclaimer in the documentation and/or other materials provided with the distribution.
   * The name of Microsoft Corporation, or the names of its contributors may not be used to endorse or promote products derived from this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE."""

by_text, missing = {}, []
by_name = {p['name']: p for p in all_of_them}
for p in libraries:
    found = texts(p)
    if not found:   # Some come without a file. Their Cargo.toml says which license it is.
        if p['license'] == 'MPL-2.0':
            found = texts(by_name['cssparser'])
        elif p['name'] == 'alloc-stdlib':
            found = texts(by_name['alloc-no-stdlib'])
        elif 'MIT' in (p['license'] or '') and 'AND' not in p['license']:
            found = [MIT.format(who=', '.join(re.sub(r'\s*<.*?>', '', a) for a in p['authors']) or f"the authors of {p['name']}")]
    if not found:
        missing.append(f"{p['name']} {p['version']} ({p['license']})")
    for t in found:
        by_text.setdefault(t, []).append(p)
if missing:
    sys.exit('No license found for: ' + ', '.join(missing))

rust = pathlib.Path(run('rustc', '--print', 'sysroot').strip()) / 'share/doc/rust'
standard = [f.read_text('utf-8', 'replace').replace('\r\n', '\n').strip() for f in (rust / 'COPYRIGHT', rust / 'LICENSE-MIT') if f.exists()]

line = '=' * 80
parts = ["OpenLTO is free software under the GNU General Public License, version 3 (see LICENSE).\n"
         "https://github.com/russellmm/OpenLTO\n\n"
         "It's built with the libraries below, which have licenses of their own. The source code of each is at\n"
         "https://crates.io/crates/NAME/VERSION.\n"]
parts += [f"{p['name']} {p['version']}: {p['license']}" for p in sorted(libraries, key=lambda p: p['name'])]
for t, ps in sorted(by_text.items(), key=lambda x: (-len(x[1]), x[1][0]['name'])):
    parts.append(f"\n{line}\n{', '.join(sorted({p['name'] for p in ps}))}\n{line}\n\n{t}")
if standard:
    parts.append(f"\n{line}\nThe Rust standard library: MIT OR Apache-2.0\n{line}\n\n" + '\n\n'.join(standard))
if any(p['name'] == 'webview2-com-sys' for p in libraries):
    parts.append(f"\n{line}\nMicrosoft WebView2 loader\n{line}\n\n{WEBVIEW}")
pathlib.Path(out).write_text('\n'.join(parts) + '\n', 'utf-8', newline='\n')
print(f'{len(libraries)} libraries, {len(by_text)} different texts')

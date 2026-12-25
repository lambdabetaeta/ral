//! Usage: `guest-acceptance <office|dev|open>` with the product's boot media, as for the desktop app.
//! `open` boots the development media and sets no grant, so that the kernel alone refuses.
//! On Apple Silicon, sign and entitle the executable; on Windows, enable WHP and stage
//! `openvmm.exe`. See `vm-image/README.md`.

#![allow(
    clippy::disallowed_methods,
    reason = "an example that serves its own gate on loopback"
)]

use std::io::{self, Read as _, Write as _};
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use desktop::{Product, RuntimeMode, StartOptions};
use exarch::policy::Profile;
use exarch::vm::{Folder, boot_media, boot_with, root_engine};
use guest_abi::init::Serial;
use ral_core::carrier::{WireTransport, dispatch_to_report};
use ral_core::egress::Host;
use ral_core::fact::{Denial, Ending, ExitCode as _, Failure, Reason};
use ral_core::own::OwnDir;
use ral_core::path::shown;
use ral_core::protocol::channel::{Liveness, WireStream};
use ral_core::protocol::{Attach, Ran, Report, Run};
use ral_core::source::SourceOrigin;
use ral_core::sync::LockExt as _;
use ral_core::{errln, outln};
use vm_manager::{Booted, FolderName, MountError, Share};

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let (product, profile, cases) = match args.next().as_deref() {
        Some("office") => (&synod::PRODUCT, None, OFFICE),
        Some("dev") => (&exarch_gui::PRODUCT, None, DEV),
        Some("open") => (&exarch_gui::PRODUCT, Some(Profile::Dangerous), OPEN),
        _ => {
            errln!(
                "usage: guest-acceptance <office|dev|open> [WORDS]\n\
                 With WORDS, only the cases that have them in their name."
            );
            return ExitCode::from(2);
        }
    };
    let words = args.next().unwrap_or_default();
    let cases: Vec<_> = (cases.iter().chain(TUNNELS))
        .filter(|(name, ..)| name.contains(&words))
        .collect();
    if cases.is_empty() {
        errln!("no case has '{words}' in its name");
        return ExitCode::from(2);
    }
    let failures = accept(product, profile, &cases).unwrap_or_else(|why| vec![why]);
    for failure in &failures {
        errln!("FAILED: {failure}");
    }
    if failures.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn accept(
    product: &Product,
    profile: Option<Profile>,
    cases: &[&Case],
) -> Result<Vec<String>, String> {
    let options = product.normalize_options(StartOptions {
        runtime: RuntimeMode::Vm,
        profile,
    })?;
    let (spec, session) = root_engine((product.vm_ceiling)(&options)?);
    let mut policy = (product.net_policy)(&options)?;
    // These cases try the way out, not the product's list.
    for host in [ORIGIN, "github.com"] {
        policy.hosts.insert(Host::parse(host)?);
    }
    let refused = [
        Host::parse("pypi.org")?,
        Host::parse("files.pythonhosted.org")?,
    ]
    .into_iter()
    .find(|host| !policy.admits(host));
    // The guest's architecture is the host's, and so is its package mirror.
    let mirror = Host::parse(if cfg!(target_arch = "aarch64") {
        "ports.ubuntu.com"
    } else {
        "archive.ubuntu.com"
    })?;
    let mirror_refused = (!policy.admits(&mirror)).then_some(mirror);
    let temp = OwnDir::for_test("guest-acceptance")
        .map_err(|why| format!("could not create the acceptance directory: {why}"))?;
    let audit = temp
        .make_dir("audit")
        .and_then(netgate::AuditLog::open)
        .map_err(|why| format!("could not open the network audit ledger: {why}"))?;
    let name = FolderName::new("A".to_owned())?;
    let folder = temp
        .make_dir("share")
        .map_err(|why| format!("could not create the folder to share as A: {why}"))?;
    let share = Share {
        folder: Folder::admit(folder.path())?.root().as_path().to_owned(),
        read_only: false,
    };
    drop(folder);

    let hypervisor =
        vm_manager::detect(boot_media(product.app, product.rootfs)?).map_err(|why| {
            format!(
                "{} boot media or backend: {}",
                product.name,
                why.worded(|path| shown(path))
            )
        })?;
    let dialer = Origin::start().map_err(|why| format!("could not start the origin: {why}"))?;
    let net = netgate::Config {
        policy: Arc::new(policy),
        audit,
        dialer: Arc::new(dialer),
    };
    let (booted, gate) = boot_with(&*hypervisor, net).map_err(|why| {
        format!(
            "could not boot {}: {}",
            product.name,
            why.worded(|path| shown(path))
        )
    })?;
    let Booted {
        mut machine,
        control,
    } = booted;
    let run = |mut control: WireStream| -> Result<Vec<String>, String> {
        machine.mount(&name, &share).map_err(|why| {
            let detail = match why {
                MountError::Refused(why) => why.worded(|path| shown(path)).to_string(),
                MountError::Ended { why, stop } => format!("the machine ended ({stop:?}): {why}"),
            };
            format!("could not share {} as A: {detail}", shown(&share.folder))
        })?;
        let serial = control
            .set_read_timeout(Some(Duration::from_secs(5)))
            .and_then(|()| Serial::read_prologue(&mut control))
            .and_then(|serial| control.set_read_timeout(None).map(|()| serial))
            .map_err(|why| format!("could not read the guest control prologue: {why}"))?;
        if serial != Serial(0) {
            return Err(format!(
                "expected root engine serial 0 on the control wire, got {serial}"
            ));
        }
        let transport = WireTransport::adopt(control, Liveness::default())
            .map_err(|why| format!("could not adopt the guest control wire: {why}"))?;
        transport.attach(Attach::fresh(spec, session));
        transport
            .await_attached(None)
            .map_err(|why| format!("could not attach the guest root engine: {why}"))?;

        let mut failures = cases
            .iter()
            .filter_map(|&&(name, source, expected)| {
                let refused = Refused {
                    pypi: refused.as_ref(),
                    mirror: mirror_refused.as_ref(),
                };
                match check(&transport, name, source, expected, &refused) {
                    Ok(()) => {
                        outln!("PASS: {name}");
                        None
                    }
                    Err(why) => Some(format!("{name}: {why}")),
                }
            })
            .collect::<Vec<_>>();
        failures.extend(
            transport
                .end(None)
                .err()
                .map(|why| format!("end guest session: {why}")),
        );
        Ok(failures)
    };
    let mut failures = run(control.into()).unwrap_or_else(|why| vec![why]);
    gate.stop();
    failures.extend(gate.join().err());
    failures.extend(
        machine
            .shutdown()
            .err()
            .map(|why| format!("shutdown failed: {}", why.worded(|path| shown(path)))),
    );
    Ok(failures)
}

/// A name that this program's own server answers for.
const ORIGIN: &str = "origin.acceptance";

/// The address it is given: a public one, which the gate would otherwise dial.
const ORIGIN_AT: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(1, 0, 0, 1)), 443);

/// The real network, and a server on this computer in place of [`ORIGIN`].
struct Origin(SocketAddr);

impl Origin {
    fn start() -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let at = listener.local_addr()?;
        std::thread::spawn(move || {
            let late = Arc::new(Mutex::new(Vec::new()));
            for stream in listener.incoming().flatten() {
                let late = Arc::clone(&late);
                std::thread::spawn(move || answer(&stream, &late));
            }
        });
        Ok(Self(at))
    }
}

/// Four bytes say what a tunnel asks for.
fn answer(mut stream: &TcpStream, late: &Mutex<Vec<u8>>) -> io::Result<()> {
    let mut asked = [0; 4];
    stream.read_exact(&mut asked)?;
    match &asked {
        b"echo" => {
            io::copy(&mut &*stream, &mut &*stream)?;
        }
        // End first, and keep what comes after.
        b"ends" => {
            stream.write_all(b"response")?;
            stream.shutdown(Shutdown::Write)?;
            let mut upload = Vec::new();
            stream.read_to_end(&mut upload)?;
            *late.lock_ignore_poison() = upload;
        }
        b"late" => stream.write_all(&late.lock_ignore_poison())?,
        // The byte left unread makes the close a reset.
        _ => {
            stream.write_all(b"half")?;
            std::thread::sleep(Duration::from_secs(1));
            return Ok(());
        }
    }
    stream.shutdown(Shutdown::Write)
}

impl netgate::Dialer for Origin {
    fn resolve(&self, host: &Host) -> io::Result<Vec<SocketAddr>> {
        if host.as_str() == ORIGIN {
            Ok(vec![ORIGIN_AT])
        } else {
            netgate::System.resolve(host)
        }
    }

    fn dial(&self, addr: SocketAddr, timeout: Duration) -> io::Result<TcpStream> {
        let addr = if addr == ORIGIN_AT { self.0 } else { addr };
        netgate::System.dial(addr, timeout)
    }
}

#[derive(Clone, Copy)]
enum Expect {
    Line(&'static str),
    Wheel,
    PdfinfoReadDenial,
    /// [`Expect::Line`] after `apt install`, or apt's failure where the mirror is off the list.
    Install(&'static str),
}

/// The hosts a case needs that the product's policy does not admit.
struct Refused<'a> {
    pypi: Option<&'a Host>,
    mirror: Option<&'a Host>,
}

type Case = (&'static str, &'static str, Expect);

fn check(
    transport: &WireTransport,
    name: &str,
    source: &str,
    expected: Expect,
    refused: &Refused<'_>,
) -> Result<(), String> {
    // An install downloads hundreds of megabytes.
    let wall = match expected {
        Expect::Install(_) => 600,
        _ => 120,
    };
    let run = Run {
        wall: Some(Duration::from_secs(wall)),
        ..Run::captured(
            source,
            SourceOrigin::named(format!("<guest-acceptance:{name}>")),
        )
    };
    let report = dispatch_to_report(transport, run, &mut (), None)
        .map_err(|lost| format!("lost the guest engine: {}", lost.into_disconnect()))?;
    let Ran {
        ending,
        rendered,
        captured,
        ..
    } = match report {
        Report::Ran(ran) => ran,
        Report::Static { rendered, .. } | Report::Faulted { rendered, .. } => return Err(rendered),
        Report::Checked { .. } => return Err("the guest only checked the source".to_owned()),
    };
    let output = captured.ok_or_else(|| "the guest report had no captured streams".to_owned())?;
    let stdout = String::from_utf8_lossy(&output.stdout.bytes);
    let stderr = String::from_utf8_lossy(&output.stderr.bytes);
    let line = |expected| {
        matches!(ending, Ending::Ok(_)) && stdout.trim_end().lines().last() == Some(expected)
    };
    let reason = match &ending {
        Ending::Err(error) => Some(error.reason()),
        _ => None,
    };
    let (pass, wanted) = match expected {
        Expect::Line(text) => (line(text), format!("exit 0 and stdout ending in {text:?}")),
        Expect::Wheel => match refused.pypi {
            None => (
                line("six-1.17.0-py2.py3-none-any.whl"),
                "exit 0 and the six wheel".into(),
            ),
            Some(host) => {
                let diagnostic =
                    format!("Tunnel connection failed: 403 '{host}' is not on the list");
                (
                    matches!(reason, Some(Reason::Process(process))
                        if process.program == "pip3" && process.failure == Failure::Exited(1))
                        && [&stdout, &stderr]
                            .iter()
                            .any(|stream| stream.contains(diagnostic.as_str())),
                    format!("pip3 exit 1 and {diagnostic:?}"),
                )
            }
        },
        Expect::Install(text) => match refused.mirror {
            None => (line(text), format!("exit 0 and stdout ending in {text:?}")),
            Some(host) => {
                let diagnostic = format!("'{host}' is not on the list");
                (
                    matches!(reason, Some(Reason::Process(process))
                        if process.program == "apt-get" && process.failure == Failure::Exited(100))
                        && [&stdout, &stderr]
                            .iter()
                            .any(|stream| stream.contains(diagnostic.as_str())),
                    format!("apt-get exit 100 and {diagnostic:?}"),
                )
            }
        },
        Expect::PdfinfoReadDenial => (
            matches!(reason, Some(Reason::Denied(denial))
                if matches!(denial.as_ref(), Denial::ExecRead { requested, .. } if requested == "pdfinfo")),
            "the ral guard to refuse read access for pdfinfo".into(),
        ),
    };
    if pass {
        Ok(())
    } else {
        Err(format!(
            "expected {wanted}; got {} (status {})\n{rendered}\nstdout: {stdout:?}\nstderr: {stderr:?}",
            ending.tag(),
            ending.code(),
        ))
    }
}

const OFFICE: &[Case] = &[
    (
        "Markdown → DOCX → PDF",
        r#"
mkdir -p A/out
cat > A/letter.md << #'# A letter

Hello from guest acceptance.
'#
pandoc A/letter.md -o A/letter.docx
soffice --headless -env:UserInstallation=file:///tmp/guest-acceptance-lo --convert-to pdf --outdir A/out A/letter.docx
python3 << #'
with open("A/out/letter.pdf", "rb") as pdf:
    assert pdf.read(4) == b"%PDF", "letter.pdf has no PDF signature"
print("%PDF")
'#
"#,
        Expect::Line("%PDF"),
    ),
    (
        "image → PDF → OCR text",
        "
mkdir -p A/out
magick -units PixelsPerInch -density 300 -size 2000x700 xc:white -font /usr/share/fonts/truetype/dejavu/DejaVuSans.ttf -pointsize 42 -gravity center -annotate 0 'ACCEPTANCE' A/scan.pdf
ocrmypdf A/scan.pdf A/out/scan.pdf
pdftotext A/out/scan.pdf -
",
        Expect::Line("ACCEPTANCE"),
    ),
    (
        "PDF → PNG via ImageMagick delegate",
        r#"
magick A/out/letter.pdf A/out/page.png
python3 << #'
with open("A/out/page.png", "rb") as png:
    assert png.read(8) == b"\x89PNG\r\n\x1a\n", "page.png has no PNG signature"
print("PNG signature")
'#
"#,
        Expect::Line("PNG signature"),
    ),
    (
        "gzip and gunzip",
        "
cat > A/plain.txt << #'a line to compress
'#
gzip -c A/plain.txt > A/plain.txt.gz
gunzip -c A/plain.txt.gz
",
        Expect::Line("a line to compress"),
    ),
    (
        "Python subprocess and shell carrier",
        r#"
python3 << #'
import os, subprocess

result = subprocess.run(["pdfinfo", "A/out/letter.pdf"], check=True, capture_output=True, text=True)
assert "Pages:" in result.stdout, result.stdout
shell_exit = os.waitstatus_to_exitcode(os.system("pdfinfo A/out/letter.pdf >/dev/null"))
assert result.returncode == shell_exit == 0, (result.returncode, shell_exit)
print(result.returncode, shell_exit)
'#
"#,
        Expect::Line("0 0"),
    ),
    (
        "pip3 download through product CONNECT policy",
        r#"
pip3 --isolated download --disable-pip-version-check --no-cache-dir --retries 0 --timeout 10 -v --index-url https://pypi.org/simple/ --no-deps --only-binary ':all:' --dest A/wheels six==1.17.0
python3 << #'
from pathlib import Path
from zipfile import is_zipfile

wheel = Path("A/wheels/six-1.17.0-py2.py3-none-any.whl")
assert is_zipfile(wheel), f"wheel is missing or not a ZIP: {wheel}"
print(wheel.name)
'#
"#,
        Expect::Wheel,
    ),
    (
        "apt refuses a program's child",
        r#"
python3 << #'
import subprocess

result = subprocess.run(["apt", "install", "-y", "hello"], capture_output=True, text=True)
assert result.returncode != 0 and "are you root?" in result.stderr, (result.returncode, result.stderr)
print("refused")
'#
"#,
        Expect::Line("refused"),
    ),
    (
        "the kernel guards what root does in a shared /tmp, and takes no modules",
        r#"
python3 << #'
from pathlib import Path

settings = ["fs/protected_symlinks", "fs/protected_hardlinks", "fs/protected_regular",
            "fs/protected_fifos", "kernel/modules_disabled"]
print(*(Path("/proc/sys", name).read_text().strip() for name in settings))
'#
"#,
        Expect::Line("1 1 2 2 1"),
    ),
    (
        "apt install tree, leaving no root process",
        r#"
to-string #'
import os, sys
from pathlib import Path

def roots():
    found = set()
    for pid in filter(str.isdigit, os.listdir("/proc")):
        try:
            # A kernel thread has no command line.
            if os.stat(f"/proc/{pid}").st_uid == 0 and Path(f"/proc/{pid}/cmdline").read_bytes():
                found.add(pid)
        except FileNotFoundError:
            pass
    return found

noted = Path("/tmp/acceptance-roots")
if sys.argv[1] == "note":
    noted.write_text(" ".join(roots()))
else:
    left = roots() - set(noted.read_text().split())
    assert not left, [Path(f"/proc/{pid}/cmdline").read_bytes() for pid in left]
'# > /tmp/acceptance-roots.py
python3 /tmp/acceptance-roots.py note
apt install tree
python3 /tmp/acceptance-roots.py check
mkdir -p /tmp/acceptance-tree/leaf
tree --noreport --charset=ascii /tmp/acceptance-tree
"#,
        Expect::Install("`-- leaf"),
    ),
    (
        "a planted .dpkg.cfg runs nothing",
        r#"
python3 << #'
from pathlib import Path

home = Path("/tmp/home")
home.mkdir(exist_ok=True)
(home / ".dpkg.cfg").write_text("pre-invoke=touch /tmp/acceptance-dpkg-ran\n")
'#
apt install hello
python3 << #'
from pathlib import Path

assert not Path("/tmp/acceptance-dpkg-ran").exists(), "dpkg ran the planted pre-invoke"
print("pre-invoke ignored")
'#
"#,
        Expect::Install("pre-invoke ignored"),
    ),
    (
        "a package script cannot set core_pattern",
        r#"
python3 << #'
from pathlib import Path

Path("/tmp/acceptance-core").write_text(Path("/proc/sys/kernel/core_pattern").read_text())
'#
apt install corekeeper
python3 << #'
from pathlib import Path

asked = Path("/etc/sysctl.d/corekeeper.conf").read_text()
assert "kernel.core_pattern" in asked, asked
before = Path("/tmp/acceptance-core").read_text()
after = Path("/proc/sys/kernel/core_pattern").read_text()
assert before == after, (before, after)
print("core_pattern unchanged")
'#
"#,
        Expect::Install("core_pattern unchanged"),
    ),
    (
        "a paper with a bibliography builds twice",
        r#"
apt install texlive-latex-base texlive-science latexmk
mkdir -p A/paper
to-string #'\documentclass{article}
\usepackage{mathpartir}
\begin{document}
A citation~\cite{dijkstra} and a rule \[\inferrule{A}{B}\]
\bibliographystyle{plain}
\bibliography{refs}
\end{document}
'# > A/paper/paper.tex
to-string #'@book{dijkstra, author={E. W. Dijkstra}, title={A Discipline of Programming},
  publisher={Prentice-Hall}, year={1976}}
'# > A/paper/refs.bib
within [dir: A/paper] {
    latexmk -pdf -interaction=nonstopmode -halt-on-error paper.tex
    latexmk -g -pdf -interaction=nonstopmode -halt-on-error paper.tex
}
python3 << #'
from pathlib import Path

assert "bibitem{dijkstra}" in Path("A/paper/paper.bbl").read_text()
with open("A/paper/paper.pdf", "rb") as pdf:
    assert pdf.read(4) == b"%PDF"
print("%PDF")
'#
"#,
        Expect::Install("%PDF"),
    ),
    (
        "law 7: guard refuses pdfinfo",
        "grant [fs: [deny: [`absolute '/usr/bin/pdfinfo']]] { pdfinfo -v }",
        Expect::PdfinfoReadDenial,
    ),
    (
        "law 7: kernel refuses pdfinfo descendant",
        r#"
grant [fs: [deny: [`absolute '/usr/bin/pdfinfo']]] {
    python3 << #'
import errno, subprocess

try:
    subprocess.run(["/usr/bin/pdfinfo", "-v"], check=True)
except PermissionError as error:
    assert error.errno == errno.EACCES, error
    print("EACCES")
else:
    raise AssertionError("pdfinfo ran despite the read exclusion")
'#
}
"#,
        Expect::Line("EACCES"),
    ),
    (
        "guest-local rename across sibling directories",
        r#"
python3 << #'
import os, tempfile
from pathlib import Path

with tempfile.TemporaryDirectory(dir='/tmp') as directory:
    root = Path(directory)
    source = root / "left" / "file"
    destination = root / "right" / "file"
    source.parent.mkdir()
    destination.parent.mkdir()
    source.write_text("rename acceptance\n")
    before = source.stat()
    os.rename(source, destination)
    assert not source.exists(), f"rename left {source} in place"
    after = destination.stat()
    assert (before.st_dev, before.st_ino) == (after.st_dev, after.st_ino), "rename changed file identity"
print("rename preserved file identity")
'#
"#,
        Expect::Line("rename preserved file identity"),
    ),
    (
        "guest commands cannot signal outside their own scope",
        r#"
gather {
    let worker = spawn "signal scope worker" {
        python3 << #'
import os, time
from pathlib import Path

pid = Path("/tmp/acceptance-pid")
pid.with_suffix(".new").write_text(str(os.getpid()))
pid.with_suffix(".new").replace(pid)
time.sleep(30)
'#
    }
    python3 << #'
import errno, os, time
from pathlib import Path

pid = Path("/tmp/acceptance-pid")
deadline = time.monotonic() + 10
while not pid.exists():
    assert time.monotonic() < deadline, "the worker did not publish its pid"
    time.sleep(0.01)
try:
    os.kill(int(pid.read_text()), 0)
except PermissionError as error:
    assert error.errno == errno.EPERM, error
    print("EPERM")
else:
    raise AssertionError("one guest command could signal another")
'#
    cancel $worker
}
"#,
        Expect::Line("EPERM"),
    ),
    (
        "cancelling a joined pipeline delivers SIGTERM",
        r#"
gather {
    let worker = spawn "joined pipeline worker" {
        cat << '' | !{
            python3 -c #'
import signal, time
from pathlib import Path

def terminate(signum, frame):
    Path("A/terminated").write_text("SIGTERM")
    raise SystemExit(0)

signal.signal(signal.SIGTERM, terminate)
Path("/tmp/acceptance-term-ready").touch()
time.sleep(30)
'# | cat
        }
    }
    python3 << #'
import time
from pathlib import Path

ready = Path("/tmp/acceptance-term-ready")
deadline = time.monotonic() + 10
while not ready.exists():
    assert time.monotonic() < deadline, "the worker did not install its SIGTERM handler"
    time.sleep(0.01)
time.sleep(1)
'#
    cancel $worker
}
cat A/terminated
"#,
        Expect::Line("SIGTERM"),
    ),
];

const DEV: &[Case] = &[
    (
        "apt install tree",
        "
apt install tree
mkdir -p A/tree/leaf
tree --noreport --charset=ascii A/tree
",
        Expect::Install("`-- leaf"),
    ),
    (
        "cargo new and build offline",
        "
within [dir: '/work/A'] {
    cargo new --vcs none hello
    within [dir: '/work/A/hello'] {
        cargo build --offline
        ./target/debug/hello
    }
}
",
        Expect::Line("Hello, world!"),
    ),
    (
        "cc builds and runs a program",
        r#"
cat > A/hello.c << #'
#include <stdio.h>
int main(void) { return puts("hello from C") == EOF; }
'#
cc A/hello.c -o A/hello-c
./A/hello-c
"#,
        Expect::Line("hello from C"),
    ),
    (
        "git init and commit",
        "
git init A/repo
cat > A/repo/README << #'guest acceptance
'#
git -C A/repo add README
git -C A/repo -c 'user.name=Acceptance' -c 'user.email=acceptance@example.invalid' commit -m 'guest acceptance'
git -C A/repo log -1 '--format=%s'
",
        Expect::Line("guest acceptance"),
    ),
    (
        "git clones over HTTPS",
        "
git clone --depth 1 https://github.com/octocat/Hello-World.git A/cloned
git -C A/cloned rev-parse --is-shallow-repository
",
        Expect::Line("true"),
    ),
    (
        "Node starts ls",
        r#"node -e #'process.stdout.write(require("node:child_process").execFileSync("ls", ["-d", "A"]))'#"#,
        Expect::Line("A"),
    ),
    (
        "Python creates and runs a venv",
        "
python3 -m venv A/venv
./A/venv/bin/python -c 'print(1)'
",
        Expect::Line("1"),
    ),
    (
        "narrowed development grant refuses a git descendant",
        r#"
grant [exec: [allow: [`name python3]]] {
    python3 << #'
import errno, subprocess

try:
    subprocess.run(["git", "--version"], check=True)
except PermissionError as error:
    assert error.errno == errno.EACCES, error
    print("EACCES")
else:
    raise AssertionError("git ran under the python3-only grant")
'#
}
"#,
        Expect::Line("EACCES"),
    ),
];

/// What the engine opens for a script is what a command could open.
const OPEN: &[Case] = &[
    (
        "ral opens nothing that only root may",
        r#"
let refused = { |name act|
    let why = try { !$act; return 'it was opened' } { |error| return $error[message] }
    if $[not !{re-match #'permission denied|is not writable'# $why}] { fail [status: 1, message: "$name: $why"] }
}
refused 'read' { let text = from-string < /etc/shadow; return () }
refused 'view-text' { let rows = view-text /etc/shadow $[1] $[2]; return () }
refused 'lend to a command' { cat < /etc/shadow }
refused 'replace' { to-string x > /etc/passwd }
refused 'append' { to-string x >> /etc/passwd }
refused 'make' { to-string x > /etc/acceptance-planted }
refused 'temp-file' { within [env: [:, TMPDIR: /etc]] { let path = temp-file; return () } }
refused 'memory' { let bytes = from-string < /proc/self/mem; return () }
echo refused
"#,
        Expect::Line("refused"),
    ),
    (
        "what ral makes is the work user's",
        r#"
let check = #'
import os, sys

path, text, mode = sys.argv[1:]
seen = os.stat(path)
assert (seen.st_uid, seen.st_gid) == (100000, 100000), (path, seen)
assert seen.st_mode & 0o777 == int(mode, 8), (path, oct(seen.st_mode))
with open(path) as file:
    found = file.read()
assert found == text, (path, found)
'#
python3 -c 'open("/tmp/acceptance-mine", "w").write("old"); __import__("os").chmod("/tmp/acceptance-mine", 0o600)'
let [row] = view-text /tmp/acceptance-mine $[1] $[2]
to-string $row[text] > /tmp/acceptance-mine
python3 -c $check /tmp/acceptance-mine old 600
to-string new > /tmp/acceptance-mine
python3 -c $check /tmp/acceptance-mine new 600
to-string er >> /tmp/acceptance-mine
python3 -c $check /tmp/acceptance-mine newer 600
to-string made > /tmp/acceptance-made
python3 -c $check /tmp/acceptance-made made 644
rm /tmp/acceptance-mine /tmp/acceptance-made
echo 'the work user'
"#,
        Expect::Line("the work user"),
    ),
    (
        "a command uses and removes what the temporary builtins make",
        r#"
let use-file = #'
import os, sys

with open(sys.argv[1], "w") as file:
    file.write("used")
os.chmod(sys.argv[1], 0o600)
os.remove(sys.argv[1])
'#
let use-dir = #'
import os, sys

inner = os.path.join(sys.argv[1], "file")
open(inner, "w").close()
os.remove(inner)
os.rmdir(sys.argv[1])
'#
with-temp-file { |path| python3 -c $use-file $path }
with-temp-dir { |path| python3 -c $use-dir $path }
let file = temp-file
python3 -c $use-file $file
let dir = temp-dir
python3 -c $use-dir $dir
echo removed
"#,
        Expect::Line("removed"),
    ),
    (
        "no command holds or finds root",
        r#"
to-string #'
import os, sys

def ids(pid):
    with open(f"/proc/{pid}/status") as file:
        rows = dict(line.split(":", 1) for line in file)
    return rows["Uid"].split(), rows["Gid"].split(), rows["Groups"].split(), int(rows["CapPrm"], 16)

work = ["100000"] * 4
assert ids("self") == (work, work, [], 0), ids("self")
try:
    os.setresuid(-1, 0, -1)
except PermissionError:
    pass
else:
    raise AssertionError("a command took root")
if sys.argv[1] == "direct":
    engine = os.getppid()
    held = ids(engine)
    assert held[0] == ["100001", "100000", "0", "100000"], held
    for name in ["mem", "environ", "maps", "fd/0"]:
        try:
            open(f"/proc/{engine}/{name}", "rb").close()
        except PermissionError:
            continue
        raise AssertionError(f"a command opened the engine's {name}")
    try:
        os.kill(engine, 0)
    except PermissionError:
        pass
    else:
        raise AssertionError("a command could signal the engine")
open("/tmp/acceptance-" + sys.argv[1], "w").close()
'# > /tmp/acceptance-ids.py
python3 /tmp/acceptance-ids.py direct
python3 /tmp/acceptance-ids.py staged | cat
grant [exec: [allow: [`name python3]]] { python3 /tmp/acceptance-ids.py granted }
grant [net: `offline] { python3 /tmp/acceptance-ids.py offline }
let survivor = detach 'acceptance' python3 [/tmp/acceptance-ids.py, detached]
retry $[100] { sleep 0.1; rm /tmp/acceptance-detached }
rm /tmp/acceptance-direct /tmp/acceptance-staged /tmp/acceptance-granted /tmp/acceptance-offline
echo 'no root'
"#,
        Expect::Line("no root"),
    ),
];

/// `source`, after the Python that opens a tunnel to [`ORIGIN`].
macro_rules! tunnelled {
    ($source:literal) => {
        concat!(
            r#"
python3 << #'
import errno, socket, threading

def proxy(host):
    s = socket.create_connection(("127.0.0.1", 3128), timeout=60)
    s.sendall(f"CONNECT {host}:443 HTTP/1.1\r\nHost: {host}:443\r\n\r\n".encode())
    return s

def tunnel(ask, s=None):
    s = s or proxy("origin.acceptance")
    head = b""
    while not head.endswith(b"\r\n\r\n"):
        byte = s.recv(1)
        assert byte, head
        head += byte
    assert head.startswith(b"HTTP/1.1 200"), head
    s.sendall(ask)
    return s

def rest(s):
    return b"".join(iter(lambda: s.recv(65536), b""))

def echoed(tunnels, size):
    done = []
    def echo(n, asked):
        sent = bytes((n + i) % 251 for i in range(size))
        s = tunnel(b"echo", asked)
        def send():
            s.sendall(sent)
            s.shutdown(socket.SHUT_WR)
        sender = threading.Thread(target=send)
        sender.start()
        got = rest(s)
        sender.join()
        s.close()
        if got == sent:
            done.append(n)
    # Every one has asked before any is served.
    asked = [proxy("origin.acceptance") for _ in range(tunnels)]
    threads = [threading.Thread(target=echo, args=[n, s]) for n, s in enumerate(asked)]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    return len(done)
"#,
            $source,
            "'#\n"
        )
    };
}

/// What `OpenVMM`'s relay cannot tell: it passes a host's whole close on as its end.
const CUT: &str = if cfg!(windows) { "ended" } else { "reset" };

/// The network, in every product.
const TUNNELS: &[Case] = &[
    (
        "each direction of a tunnel ends alone",
        tunnelled!(
            r#"
s = tunnel(b"echo" + b"x" * 1000)
s.shutdown(socket.SHUT_WR)
assert rest(s) == b"x" * 1000

s = tunnel(b"ends")
assert rest(s) == b"response"
s.sendall(b"after the end")
s.shutdown(socket.SHUT_WR)
for _ in range(50):
    late = rest(tunnel(b"late"))
    if late:
        break
    threading.Event().wait(0.1)
assert late == b"after the end", late
print("apart")
"#
        ),
        Expect::Line("apart"),
    ),
    (
        "a cut download",
        tunnelled!(
            r#"
s = tunnel(b"cut!?")
half = b""
while len(half) < 4:
    half += s.recv(4 - len(half))
assert half == b"half", half
try:
    assert s.recv(1) == b""
    print("ended")
except ConnectionResetError:
    print("reset")
"#
        ),
        Expect::Line(CUT),
    ),
    (
        "one tunnel, a mebibyte each way",
        tunnelled!("print(echoed(1, 1 << 20))\n"),
        Expect::Line("1"),
    ),
    (
        "more short tunnels at once than PID 1 carries",
        tunnelled!("print(echoed(80, 1000))\n"),
        Expect::Line("80"),
    ),
    (
        "more tunnels at once than PID 1 carries, a mebibyte each way",
        tunnelled!("print(echoed(80, 1 << 20))\n"),
        Expect::Line("80"),
    ),
    (
        "an unlisted host is refused by name",
        tunnelled!(
            r#"
said = rest(proxy("unlisted.acceptance")).decode()
assert said.startswith("HTTP/1.1 403 "), said
assert "'unlisted.acceptance' is not on the list" in said, said
print("refused")
"#
        ),
        Expect::Line("refused"),
    ),
    (
        "the proxy is the only way out, and its port is taken",
        tunnelled!(
            r#"
def refusal(act):
    try:
        act()
    except OSError as error:
        return errno.errorcode[error.errno]
    return "allowed"

print(
    refusal(lambda: socket.socket(socket.AF_VSOCK, socket.SOCK_STREAM)),
    refusal(lambda: socket.create_connection(("1.1.1.1", 443), timeout=10)),
    refusal(lambda: socket.create_server(("127.0.0.1", 3128), reuse_port=True)),
)
"#
        ),
        Expect::Line("EPERM ENETUNREACH EADDRINUSE"),
    ),
    (
        "an offline command finds no proxy",
        r#"
grant [net: `offline] {
    python3 << #'
import errno, socket

for address in [("127.0.0.1", 3128), ("1.1.1.1", 443)]:
    try:
        socket.create_connection(address, timeout=10)
        print("reached", end=" ")
    except OSError as error:
        print(errno.errorcode[error.errno], end=" ")
print("offline")
'#
}
"#,
        Expect::Line("ECONNREFUSED ENETUNREACH offline"),
    ),
];

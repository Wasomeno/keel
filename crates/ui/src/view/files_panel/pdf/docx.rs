//! Make a paginated preview without modifying the original or attaching to
//! an interactive LibreOffice session.
use std::{
    fs, io,
    os::unix::{fs::DirBuilderExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub(super) struct Workspace(PathBuf);

impl Workspace {
    fn new() -> io::Result<Self> {
        let dir = std::env::temp_dir().join(format!("keel-docx-{}", uuid::Uuid::new_v4()));
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        Ok(Self(dir))
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn converter() -> Option<PathBuf> {
    let home = std::env::home_dir();
    let app = "Applications/LibreOffice.app/Contents/MacOS/soffice";
    // GUI launches often have a minimal PATH. Only use known installation
    // locations, never a program from the document's working directory.
    [
        Some(Path::new("/").join(app)),
        home.as_ref().map(|dir| dir.join(app)),
        Some(PathBuf::from("/opt/homebrew/bin/soffice")),
        Some(PathBuf::from("/usr/local/bin/soffice")),
        home.map(|dir| dir.join(".cache/codex-runtimes/codex-primary-runtime/dependencies/native/libreoffice-headless/libreoffice/LibreOfficeDev.app/Contents/MacOS/soffice")),
    ]
    .into_iter()
    .flatten()
    .find(|path| path.is_absolute() && path.is_file())
}

pub(super) fn convert(source: &Path) -> io::Result<(PathBuf, Workspace)> {
    let program = converter().ok_or(io::ErrorKind::NotFound)?;
    let workspace = Workspace::new()?;
    let dir = &workspace.0;
    let profile = url::Url::from_directory_path(dir.join("profile"))
        .map_err(|_| io::ErrorKind::InvalidInput)?;
    // A fixed basename also handles uppercase extensions and unusual filenames.
    fs::copy(source, dir.join("preview.docx"))?;
    let mut child = Command::new(program)
        .current_dir(dir)
        .arg(format!("-env:UserInstallation={profile}"))
        .args([
            "--headless",
            "--norestore",
            "--convert-to",
            "pdf:writer_pdf_Export",
            "--outdir",
            ".",
            "preview.docx",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    let start = Instant::now();
    let pdf = dir.join("preview.pdf");
    loop {
        if let Some(status) = child.try_wait()? {
            if status.success() && pdf.is_file() {
                // Remove the input and profile on the worker. Only the PDF
                // needs to survive while the panel lazily rasterizes pages.
                let _ = fs::remove_file(dir.join("preview.docx"));
                let _ = fs::remove_dir_all(dir.join("profile"));
                return Ok((pdf, workspace));
            }
            return Err(io::Error::other("DOCX export failed"));
        }
        if start.elapsed() >= Duration::from_secs(30) {
            // SAFETY: the child is the leader of its own process group and
            // hasn't been reaped. Terminate the launcher and its workers.
            unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
            let _ = child.wait();
            return Err(io::ErrorKind::TimedOut.into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn docx_page_break_and_preview_lifetime() {
    if converter().is_none() {
        return;
    }
    let input = Workspace::new().unwrap();
    let dir = &input.0;
    fs::create_dir(dir.join("_rels")).unwrap();
    fs::create_dir(dir.join("word")).unwrap();
    fs::write(dir.join("[Content_Types].xml"), r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
        <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
        <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
    </Types>"#).unwrap();
    fs::write(dir.join("_rels/.rels"), r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
        <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
    </Relationships>"#).unwrap();
    fs::write(dir.join("word/document.xml"), r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
        <w:body><w:p><w:r><w:t>First</w:t><w:br w:type="page"/><w:t>Second</w:t></w:r></w:p></w:body>
    </w:document>"#).unwrap();
    let source = dir.join("Product Guide.DOCX");
    assert!(
        Command::new("/usr/bin/zip")
            .current_dir(dir)
            .arg("-q")
            .arg(&source)
            .args(["[Content_Types].xml", "_rels/.rels", "word/document.xml"])
            .status()
            .unwrap()
            .success()
    );
    let original = fs::read(&source).unwrap();
    let doc = super::Document::from_docx(&source).unwrap();
    assert_eq!(doc.metrics.pages.len(), 2);
    let output = doc.source.clone();
    assert!(output.is_file());
    drop(doc);
    assert!(!output.parent().unwrap().exists());
    assert_eq!(fs::read(source).unwrap(), original);
}

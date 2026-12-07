//! Renders Markdown to PDF without a browser, a converter process, or a network server.

use std::fs;
use std::io::{self, Write as _};
use std::path::Path;

use markdown2pdf::fonts::{FontConfig, FontSource};
use markdown2pdf::markdown::{Lexer, Token};
use markdown2pdf::render::render_to_bytes;
use markdown2pdf::styling::{DocumentConfig, ResolvedSecurity, TextAlignment, resolve};

use super::mermaid;

pub(super) fn export(source: &Path, destination: &Path) -> Result<(), String> {
    let markdown = fs::read_to_string(source)
        .map_err(|error| format!("Could not read {}: {error}", source.display()))?;
    let pdf = render(markdown)
        .map_err(|error| format!("Could not render {}: {error}", source.display()))?;
    save(destination, &pdf)
        .map_err(|error| format!("Could not save {}: {error}", destination.display()))
}

fn render(markdown: String) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut tokens = Lexer::new(markdown).parse()?;
    let scratch = tempfile::Builder::new().prefix("pi-gpui-pdf-").tempdir()?;
    let diagrams = scratch.path().join("diagrams");
    fs::create_dir(&diagrams)?;
    let mut next_diagram = 0;
    prepare_tokens(&mut tokens, &diagrams, &mut next_diagram)?;
    let fonts = bundled_fonts(scratch.path())?;
    let mut style = resolve(DocumentConfig::default(), Some("github"))?;
    style.headings[0].text_align = TextAlignment::Left;
    style.metadata.creator = Some("Pi GPUI".into());
    style.security = ResolvedSecurity {
        image_root: Some(diagrams),
        allow_absolute_image_paths: false,
        allow_remote_images: false,
    };
    let pdf = render_to_bytes(tokens, style, Some(&fonts))?;
    if !pdf.starts_with(b"%PDF-") {
        return Err("The renderer did not produce a PDF.".into());
    }
    Ok(pdf)
}

fn bundled_fonts(directory: &Path) -> io::Result<FontConfig> {
    // The renderer finds bold and italic variants next to the regular face.
    for (name, data) in [
        (
            "NotoSans-Regular.ttf",
            include_bytes!("../../assets/fonts/noto-sans/NotoSans-Regular.ttf").as_slice(),
        ),
        (
            "NotoSans-Bold.ttf",
            include_bytes!("../../assets/fonts/noto-sans/NotoSans-Bold.ttf").as_slice(),
        ),
        (
            "NotoSans-Italic.ttf",
            include_bytes!("../../assets/fonts/noto-sans/NotoSans-Italic.ttf").as_slice(),
        ),
        (
            "NotoSans-BoldItalic.ttf",
            include_bytes!("../../assets/fonts/noto-sans/NotoSans-BoldItalic.ttf").as_slice(),
        ),
        (
            "JetBrainsMonoNL-Regular.ttf",
            include_bytes!("../../assets/fonts/JetBrainsMonoNL-Regular.ttf").as_slice(),
        ),
        (
            "JetBrainsMonoNL-Bold.ttf",
            include_bytes!("../../assets/fonts/JetBrainsMonoNL-Bold.ttf").as_slice(),
        ),
        (
            "JetBrainsMonoNL-Italic.ttf",
            include_bytes!("../../assets/fonts/JetBrainsMonoNL-Italic.ttf").as_slice(),
        ),
        (
            "JetBrainsMonoNL-BoldItalic.ttf",
            include_bytes!("../../assets/fonts/JetBrainsMonoNL-BoldItalic.ttf").as_slice(),
        ),
    ] {
        fs::write(directory.join(name), data)?;
    }
    Ok(FontConfig::new()
        .with_default_font_source(FontSource::file(directory.join("NotoSans-Regular.ttf")))
        .with_code_font_source(FontSource::file(
            directory.join("JetBrainsMonoNL-Regular.ttf"),
        )))
}

fn prepare_tokens(tokens: &mut [Token], diagrams: &Path, next: &mut usize) -> io::Result<()> {
    for token in tokens {
        match token {
            Token::Code {
                language,
                content,
                block: true,
            } if language.eq_ignore_ascii_case("mermaid") => {
                if let Ok(png) = mermaid::render_png(content) {
                    let filename = format!("mermaid-{next}.png");
                    *next += 1;
                    fs::write(diagrams.join(&filename), png)?;
                    // Only app-generated images can reach the renderer. A block keeps
                    // the diagram separate even when the next line starts a paragraph.
                    *token = Token::HtmlBlock(format!(
                        r#"<img src="{filename}" alt="Mermaid diagram">"#
                    ));
                }
            }
            Token::Image { alt, .. } => {
                let alt = Token::collect_all_text(alt);
                *token = Token::Text(if alt.is_empty() {
                    alt
                } else {
                    format!("[image: {alt}]")
                });
            }
            Token::HtmlInline(html) | Token::HtmlBlock(html) => {
                *token = Token::Text(std::mem::take(html));
            }
            Token::Link { url, content, .. } if !is_pdf_link(url) => {
                *token = Token::Text(Token::collect_all_text(content));
            }
            Token::Heading(content, _)
            | Token::Emphasis { content, .. }
            | Token::StrongEmphasis(content)
            | Token::BlockQuote(content)
            | Token::ListItem { content, .. }
            | Token::Link { content, .. }
            | Token::FootnoteDefinition { content, .. }
            | Token::InlineFootnote { content, .. }
            | Token::Strikethrough(content)
            | Token::Highlight(content) => prepare_tokens(content, diagrams, next)?,
            Token::Admonition { title, body, .. } => {
                if let Some(title) = title {
                    prepare_tokens(title, diagrams, next)?;
                }
                prepare_tokens(body, diagrams, next)?;
            }
            Token::DefinitionList { entries } => {
                for entry in entries {
                    for content in entry.terms.iter_mut().chain(&mut entry.definitions) {
                        prepare_tokens(content, diagrams, next)?;
                    }
                }
            }
            Token::Table { headers, rows, .. } => {
                for cell in headers.iter_mut().chain(rows.iter_mut().flatten()) {
                    prepare_tokens(&mut cell.content, diagrams, next)?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn is_pdf_link(url: &str) -> bool {
    url.starts_with('#')
        || url.split_once(':').is_some_and(|(scheme, _)| {
            ["https", "http", "mailto"]
                .iter()
                .any(|allowed| scheme.eq_ignore_ascii_case(allowed))
        })
}

fn save(destination: &Path, pdf: &[u8]) -> io::Result<()> {
    let directory = destination.parent().unwrap_or_else(|| Path::new("."));
    let mut staged = tempfile::NamedTempFile::new_in(directory)?;
    staged.write_all(pdf)?;
    staged.persist(destination).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_table_and_mermaid_over_existing_pdf() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("report.md");
        let destination = directory.path().join("report.pdf");
        fs::write(&destination, b"old contents").unwrap();
        fs::write(&source, "# Отчёт\n\n| Endpoint | Status |\n| --- | --- |\n| `/actuator/health` | **Ready** |\n\n```mermaid\nflowchart LR\nA[Client] --> B[Server]\n```\n").unwrap();

        export(&source, &destination).unwrap();

        let bytes = fs::read(destination).unwrap();
        assert!(bytes.starts_with(b"%PDF-"));
        let subtype = b"/Subtype";
        assert!(
            bytes
                .windows(subtype.len())
                .enumerate()
                .any(|(index, key)| {
                    key == subtype
                        && bytes[index + subtype.len()..]
                            .trim_ascii_start()
                            .starts_with(b"/Image")
                })
        );
    }

    #[test]
    fn document_cannot_supply_an_image_or_raw_html() {
        let source = "![Alt](https://example.invalid/file.png)\n\n<img src=\"C:/image.png\">\n";
        let mut tokens = Lexer::new(source.into()).parse().unwrap();
        let directory = tempfile::tempdir().unwrap();

        let mut next_diagram = 0;
        prepare_tokens(&mut tokens, directory.path(), &mut next_diagram).unwrap();

        assert!(tokens.contains(&Token::Text("[image: Alt]".into())));
        assert!(
            tokens
                .iter()
                .any(|token| matches!(token, Token::Text(text) if text.starts_with("<img ")))
        );
        assert_eq!(directory.path().read_dir().unwrap().count(), 0);
    }
}

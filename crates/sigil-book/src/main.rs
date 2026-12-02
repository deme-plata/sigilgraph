//! sigil-book — "Shadows in the Chain" book generator, SIGIL-native.
//!
//! Ported from Quillon Graph's `shadowchain-writer` (Server Beta), whose book
//! wrapper (`shadows-complete-improved.tex`) hand-assembled the LaTeX and
//! `\input{..}`-ed chapter files from the working directory. This version
//! builds the document through the **`flux-arxiv-latex` AST** (`Document` +
//! `Block`) and `include_str!`-embeds the *improved* chapter `.tex` files, so
//! the binary is fully self-contained.
//!
//! It reproduces the original wrapper faithfully (`book`, 12pt/letterpaper, the
//! neon cyberpunk preamble + titlepage) and adds the pandoc compatibility shims
//! (`\tightlist`, `\passthrough`) the chapter content needs to compile.
//!
//! Chapter 6 ("The Sigil Veil") is new — the SIGIL-secrecy chapter, written for
//! this network: provenance-signed binaries, four committed state roots, 10 ms
//! tip-verification, and the zero-knowledge mixer.
//!
//! Usage:
//!   sigil-book                 # render + compile PDF into ./book-out/
//!   sigil-book --tex-only      # render the .tex, skip PDF compilation
//!   sigil-book --out <dir>     # output directory (default: book-out)
//!   sigil-book --da            # the Danish edition instead: chapters 1--5,
//!                              # "Skygger i kæden" (1--3 translated 2026-11-19,
//!                              # 4--5 on 2026-11-23)

use flux_arxiv_latex::{Block, Document};

/// Part dividers, keyed by the chapter number they precede. The book's arc
/// splits cleanly into three movements: the dead network, the living one, and
/// the forest of many. Emitted as a `\part{..}` before the matching chapter.
const PARTS: &[(usize, &str, &str)] = &[
    (1, "Part One: The Veil",
     "What you hide in a crowd can be found. What you trust can be betrayed."),
    (6, "Part Two: The Sigil",
     "Verify before you trust --- and build a world where you can."),
    (16, "Part Three: The Forest",
     "No system should be the last. A truth is only safe when many can check it."),
];

/// (embedded improved chapter content, "N: Title"). Each `.tex` carries its own
/// `\section{Chapter N: ...}` heading, so we emit it verbatim as `Block::Raw`.
const CHAPTERS: &[(&str, &str)] = &[
    (include_str!("../assets/chapter1_content_improved.tex"), "1: Digital Shadows"),
    (include_str!("../assets/chapter2_content_improved.tex"), "2: The Architect's Game"),
    (include_str!("../assets/chapter3_content_improved.tex"), "3: Quantum Entanglement"),
    (include_str!("../assets/chapter4_content_improved.tex"), "4: The Singapore Protocol"),
    (include_str!("../assets/chapter5_content_improved.tex"), "5: The Moscow Gambit"),
    (include_str!("../assets/chapter6_content_improved.tex"), "6: The Sigil Veil"),
    (include_str!("../assets/chapter7_content_improved.tex"), "7: The Builders' Quorum"),
    (include_str!("../assets/chapter8_content_improved.tex"), "8: The Twenty-One Million"),
    (include_str!("../assets/chapter9_content_improved.tex"), "9: The Agents' Witness"),
    (include_str!("../assets/chapter10_content_improved.tex"), "10: Reproducible Minds"),
    (include_str!("../assets/chapter11_content_improved.tex"), "11: The Bookseller's Node"),
    (include_str!("../assets/chapter12_content_improved.tex"), "12: The Everything Merchant"),
    (include_str!("../assets/chapter13_content_improved.tex"), "13: The Sync That Lied"),
    (include_str!("../assets/chapter14_content_improved.tex"), "14: The Onion and the Eye"),
    (include_str!("../assets/chapter15_content_improved.tex"), "15: The University of No One"),
    (include_str!("../assets/chapter16_content_improved.tex"), "16: The Bridge of Two Truths"),
    (include_str!("../assets/chapter17_content_improved.tex"), "17: The Cost of Truth"),
    (include_str!("../assets/chapter18_content_improved.tex"), "18: The Night the Network Rewrote Itself"),
    (include_str!("../assets/chapter19_content_improved.tex"), "19: The Price of a Promise"),
    (include_str!("../assets/chapter20_content_improved.tex"), "20: The Unhurried Clock"),
    (include_str!("../assets/chapter21_content_improved.tex"), "21: The Day the Keys Fell"),
    (include_str!("../assets/chapter22_content_improved.tex"), "22: The Half the World"),
    (include_str!("../assets/chapter23_content_improved.tex"), "23: The Wages of Machines"),
    (include_str!("../assets/chapter24_content_improved.tex"), "24: The Pool of Many Hands"),
    (include_str!("../assets/chapter25_content_improved.tex"), "25: The Light in the Pocket"),
    (include_str!("../assets/chapter26_content_improved.tex"), "26: The First Block of the Rest"),
    (include_str!("../assets/chapter27_content_improved.tex"), "27: The Balance That Never Fell"),
    (include_str!("../assets/chapter28_content_improved.tex"), "28: The Lock With a Clock"),
];

/// The Part One → Part Two bridge: two years pass between Istanbul and
/// Belgrade; Kronos fragments and rebrands; Frankfurt explains Marcus's
/// warning; the Veil years end at the thesis the Sigil answers. Emitted after
/// Chapter 5, before the Part Two divider (unnumbered, so chapter numbering
/// is untouched).
const INTERLUDE: &str = include_str!("../assets/interlude_the_honest_war.tex");

/// The Danish edition (`--da`): "Skygger i kæden", chapters 1--5 (all of Part
/// One), translated from the English chapter files above (1--3 on 2026-11-19,
/// 4--5 on 2026-11-23). Same engine and neon
/// styling as the English book; its own title page, Danish fixed strings, and
/// labels prefixed `da-` so they never collide with the English ones.
const CHAPTERS_DA: &[(&str, &str)] = &[
    (include_str!("../assets/da/chapter1_da.tex"), "1: Digitale skygger"),
    (include_str!("../assets/da/chapter2_da.tex"), "2: Arkitektens spil"),
    (include_str!("../assets/da/chapter3_da.tex"), "3: Kvantesammenfiltring"),
    (include_str!("../assets/da/chapter4_da.tex"), "4: Singapore-protokollen"),
    (include_str!("../assets/da/chapter5_da.tex"), "5: Moskva-gambitten"),
];

/// A bonus chapter written for the Danish edition only (2026-11-19, Viktor's
/// request): Elena Voss and the Quillon Graph water robots (`water_bot.rs` in
/// q-trading-bot), with the real mechanics and the real coins, QUG and SIGIL.
/// Placed after the last translated chapter, outside the novel's chronology
/// (chapter 3 ends "Men først: Singapore", so chapter 4 must follow it directly).
const BONUS_DA: (&str, &str) = (
    include_str!("../assets/da/bonus_vandrobotterne_da.tex"),
    "Bonus: Vandrobotterne",
);

/// Part One's divider in Danish (the English one is `PARTS[0]`).
const PART_ONE_DA: (&str, &str) = (
    "Første del: Sløret",
    "Det, du gemmer i mængden, kan findes. Det, du stoler på, kan svigte.",
);

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let tex_only = args.iter().any(|a| a == "--tex-only");
    let danish = args.iter().any(|a| a == "--da");
    let out_dir = args
        .windows(2)
        .find(|w| w[0] == "--out")
        .map(|w| w[1].clone())
        .unwrap_or_else(|| "book-out".to_string());
    let job = if danish { "skygger_i_kaeden_kapitel_1-5" } else { "shadows_in_the_chain_improved" };

    if danish {
        println!("📚 sigil-book — \"Skygger i kæden\" (dansk udgave, kapitel 1–5)");
    } else {
        println!("📚 sigil-book — \"Shadows in the Chain\" (IMPROVED + Sigil Veil)");
    }
    println!("   engine: flux-arxiv-latex AST → render → compile_pdf");

    let doc = if danish { build_document_da() } else { build_document() };

    let tex = doc.render();
    std::fs::create_dir_all(&out_dir).expect("create out dir");
    let tex_path = format!("{}/{}.tex", out_dir, job);
    std::fs::write(&tex_path, &tex).expect("write tex");
    println!("✓ Wrote {} ({} bytes)", tex_path, tex.len());

    if tex_only {
        println!("ℹ --tex-only: skipping PDF compilation.");
        return;
    }

    println!("🔨 Compiling PDF (tectonic → pdflatex fallback)...");
    let result = doc.compile_pdf(&out_dir, job);
    if result.success {
        println!(
            "✅ PDF compiled: {}",
            result.pdf_path.unwrap_or_else(|| format!("{}/{}.pdf", out_dir, job))
        );
    } else {
        eprintln!("⚠ PDF compilation failed (the .tex above is still valid).");
        eprintln!("--- engine log (tail) ---");
        for line in result.log.lines().rev().take(20).collect::<Vec<_>>().into_iter().rev() {
            eprintln!("{}", line);
        }
        std::process::exit(1);
    }
}

/// Verbatim preamble (after packages, before \begin{document}). Matches the
/// original wrapper's neon scheme + titleformat + hypersetup + fancyhdr, and
/// adds the pandoc shims the chapter `.tex` content requires. Shared by the
/// English book and the Danish edition (which swaps a few strings in it).
fn preamble_en() -> &'static str {
    r#"% pandoc compatibility shims (chapter content is pandoc-generated LaTeX)
\providecommand{\tightlist}{\setlength{\itemsep}{0pt}\setlength{\parskip}{0pt}}
\providecommand{\passthrough}[1]{#1}

% Cyberpunk noir color scheme
\definecolor{neonblue}{RGB}{0,255,255}
\definecolor{neongreen}{RGB}{57,255,20}
\definecolor{neonpink}{RGB}{255,16,240}
\definecolor{darkbg}{RGB}{10,10,15}

% Chapters are \section{Chapter N: ...} in a `book` with no \chapter, so LaTeX
% printed them as "0.N". The titles carry their own numbers: number parts only.
\setcounter{secnumdepth}{-1}

% Custom styling
\titleformat{\part}[display]
  {\normalfont\centering\color{neonpink}}
  {\Large\scshape Part \thepart}{18pt}{\Huge\bfseries\color{neonblue}}

\titleformat{\chapter}[display]
  {\normalfont\huge\bfseries\color{neonblue}}
  {\chaptertitlename\ \thechapter}{20pt}{\Huge}

\titleformat{\section}
  {\normalfont\Large\bfseries\color{neongreen}}
  {\thesection}{1em}{}

\titleformat{\subsection}
  {\normalfont\large\bfseries\color{neonpink}}
  {\thesubsection}{1em}{}

% Hyperlink styling
\hypersetup{
    colorlinks=true,
    linkcolor=neonblue,
    filecolor=neonpink,
    urlcolor=neongreen,
    pdftitle={Shadows in the Chain - Complete Manuscript},
    pdfauthor={AI-Generated Fiction},
    pdfsubject={Cyberpunk Thriller},
    pdfkeywords={quantum computing, cryptography, thriller, cyberpunk, sigil}
}

% Header/footer
\pagestyle{fancy}
\fancyhf{}
\fancyhead[LE,RO]{\thepage}
\fancyhead[LO]{\textit{Shadows in the Chain}}
\fancyhead[RE]{\textit{\leftmark}}
\renewcommand{\headrulewidth}{0.4pt}"#
}

/// The `book` class, packages and preamble both editions share.
fn base_document(preamble: &str) -> Document {
    Document::new("book")
        .option("12pt")
        .option("letterpaper")
        .package_opt("inputenc", &["utf8"])
        .package_opt("fontenc", &["T1"])
        .package_opt("geometry", &["margin=1in"])
        .package("hyperref")
        .package("graphicx")
        .package("xcolor")
        .package("fancyhdr")
        .package("titlesec")
        .package("tcolorbox")
        .preamble(preamble)
}

/// Assemble the `book` document, faithful to `shadows-complete-improved.tex`.
fn build_document() -> Document {
    let preamble = preamble_en();

    // Title page + TOC, reproduced from the original wrapper (Chapters 1--6).
    let frontmatter = r#"\begin{titlepage}
    \centering
    \vspace*{2cm}

    {\Huge\bfseries\color{neonblue} SHADOWS IN THE CHAIN\par}
    \vspace{1cm}
    {\Large\itshape A Quantum Conspiracy Thriller\par}
    \vspace{2cm}

    {\large\color{neongreen}
    A Novel of Post-Quantum Cryptography,\\
    Algorithmic Governance,\\
    and the Price of Freedom\\
    \par}

    \vfill

    {\large\color{neonpink} Chapters 1--28\par}
    {\large Expert-Improved Edition --- the Sigil Cycle\par}

    \vfill

    {\large \today\par}
\end{titlepage}

% Opening epigraph page --- the book's thesis in three lines.
\thispagestyle{empty}
\vspace*{0.32\textheight}
\begin{center}
{\Large\itshape\color{neongreen} Verify before you trust.\par}
\vspace{0.5em}
{\itshape And then, having verified ---\par}
{\itshape trust, and keep watching.\par}
\vspace{2em}
{\small\color{neonpink}---\ the only law of the Sigil}
\end{center}
\newpage

\tableofcontents
\newpage"#;

    let mut doc = base_document(preamble).add(Block::Raw(frontmatter.to_string()));

    for (idx, (content, title)) in CHAPTERS.iter().enumerate() {
        let chapter_no = idx + 1;
        if chapter_no == 6 {
            println!("✓ Including Interlude: The Honest War");
            doc = doc.add(Block::Raw(format!(
                "\n% Interlude: The Honest War (Part One → Part Two bridge)\n{}",
                INTERLUDE
            )));
        }
        if let Some((_, part_title, part_blurb)) = PARTS.iter().find(|(n, _, _)| *n == chapter_no) {
            println!("§ {}", part_title);
            // \part with a centred epigraph blurb beneath the heading.
            doc = doc.add(Block::Raw(format!(
                "\n\\part{{{}}}\n\\begin{{center}}\\itshape\\color{{neongreen}} {} \\end{{center}}\n\\vspace{{1em}}",
                part_title, part_blurb
            )));
        }
        println!("✓ Including chapter {}", title);
        doc = doc.add(Block::Raw(format!("\n% Chapter {}\n{}", title, content)));
    }

    doc
}

/// Added to the shared preamble for the Danish edition. Epsilon's TeX Live
/// has neither babel's Danish module nor Danish hyphenation patterns, so the
/// fixed strings are set by hand and automatic hyphenation is switched off:
/// English patterns would split Danish words in the wrong places. Explicit
/// hyphens ("Nexus Veil-protokollen") may still break a line.
const PREAMBLE_DA_EXTRA: &str = r#"

% Danish edition (sigil-book --da)
\renewcommand{\contentsname}{Indhold}
\renewcommand{\partname}{Del}
\hyphenpenalty=10000
% Without hyphenation, long compounds (overførselsprotokollen) and the
% in-world system alerts (QUANTUM_ANCHOR_IMMINENT) pushed 11 lines into the
% margin: let lines stretch instead, and allow a break after an underscore.
\sloppy
\emergencystretch=3em
\DeclareRobustCommand{\_}{\textunderscore\allowbreak}
\newcommand{\danskdato}{\the\day.~\ifcase\month\or januar\or februar\or marts\or april\or maj\or juni\or juli\or august\or september\or oktober\or november\or december\fi\ \the\year}"#;

/// Title page, epigraph page and table of contents of the Danish edition.
const FRONTMATTER_DA: &str = r#"\begin{titlepage}
    \centering
    \vspace*{2cm}

    {\Huge\bfseries\color{neonblue} SKYGGER I KÆDEN\par}
    \vspace{1cm}
    {\Large\itshape En konspirationsthriller fra kvantealderen\par}
    \vspace{2cm}

    {\large\color{neongreen}
    En roman om kvantesikker kryptografi,\\
    algoritmisk styring\\
    og frihedens pris\\
    \par}

    \vfill

    {\large\color{neonpink} Kapitel 1--5 og bonuskapitlet »Vandrobotterne«\par}
    {\large Dansk udgave --- Sigil-cyklussen\par}
    \vspace{0.8em}
    {\normalsize\itshape Oversat fra engelsk. Originaltitel: \emph{Shadows in the Chain}.\par}
    \vspace{0.3em}
    {\small Hele romanen, kapitel 1--28, på engelsk:\\
    \url{https://sigilgraph.org/downloads/shadows-in-the-chain.pdf}\par}

    \vfill

    {\large \danskdato\par}
\end{titlepage}

% Epigraph page --- the book's thesis in three lines.
\thispagestyle{empty}
\vspace*{0.32\textheight}
\begin{center}
{\Large\itshape\color{neongreen} Verificér, før du stoler på.\par}
\vspace{0.5em}
{\itshape Og når du har verificeret --\par}
{\itshape stol så på, og bliv ved med at holde øje.\par}
\vspace{2em}
{\small\color{neonpink}---\ Sigils eneste lov}
\end{center}
\newpage

\tableofcontents
\newpage"#;

/// Closing note of the Danish edition: where the story goes on.
const AFTERWORD_DA: &str = r#"
\begin{center}\rule{0.5\linewidth}{0.5pt}\end{center}
\begin{center}\itshape
Romanen fortsætter med mellemspillet \emph{The Honest War} og anden del,\\
\emph{The Sigil}, fra kapitel 6 --\\
indtil videre kun på engelsk:
\url{https://sigilgraph.org/downloads/shadows-in-the-chain.pdf}
\end{center}"#;

/// Assemble the Danish edition: the English preamble with its user-visible
/// strings swapped, then Part One (chapters 1--5) in Danish. Every swap must
/// find its anchor, so an edit to the English preamble cannot silently leave
/// English text in the Danish book.
fn build_document_da() -> Document {
    let mut preamble = preamble_en().to_string();
    for (from, to) in [
        (
            "pdftitle={Shadows in the Chain - Complete Manuscript}",
            "pdftitle={Skygger i kæden - kapitel 1-5 og Vandrobotterne (dansk udgave)}",
        ),
        ("pdfsubject={Cyberpunk Thriller}", "pdfsubject={Cyberpunk-thriller}"),
        (
            "pdfkeywords={quantum computing, cryptography, thriller, cyberpunk, sigil}",
            "pdfkeywords={kvantecomputere, kryptografi, thriller, cyberpunk, sigil}",
        ),
        (r"{\Large\scshape Part \thepart}", r"{\Large\scshape Del \thepart}"),
        (
            r"\fancyhead[LO]{\textit{Shadows in the Chain}}",
            r"\fancyhead[LO]{\textit{Skygger i kæden}}",
        ),
    ] {
        assert!(preamble.contains(from), "Danish edition: preamble anchor missing: {from}");
        preamble = preamble.replacen(from, to, 1);
    }
    preamble.push_str(PREAMBLE_DA_EXTRA);

    let mut doc = base_document(&preamble).add(Block::Raw(FRONTMATTER_DA.to_string()));

    println!("§ {}", PART_ONE_DA.0);
    doc = doc.add(Block::Raw(format!(
        "\n\\part{{{}}}\n\\begin{{center}}\\itshape\\color{{neongreen}} {} \\end{{center}}\n\\vspace{{1em}}",
        PART_ONE_DA.0, PART_ONE_DA.1
    )));
    for (content, title) in CHAPTERS_DA {
        println!("✓ Including chapter {}", title);
        doc = doc.add(Block::Raw(format!("\n% Kapitel {}\n{}", title, content)));
    }
    println!("✓ Including chapter {}", BONUS_DA.1);
    doc = doc.add(Block::Raw(format!("\n% {}\n{}", BONUS_DA.1, BONUS_DA.0)));
    doc.add(Block::Raw(AFTERWORD_DA.to_string()))
}

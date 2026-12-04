use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;

use crate::metrics::{GlossaryPair, RunMetrics, SectionDiagnostics};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SectionReport {
    pub section_idx: i64,
    pub section_id: String,
    pub status: String,
    pub source_text: String,
    pub translation_text: String,
    /// 按章节字符比例切片对齐的人工参照译文（可选）
    pub reference_slice: Option<String>,
    /// 对比旧批次时填充的基线译文（可选）
    pub baseline_text: Option<String>,
    pub diagnostics: SectionDiagnostics,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChapterReport {
    pub chapter_idx: i64,
    pub title: String,
    pub status: String,
    pub reference_title: Option<String>,
    pub reference_full_text: Option<String>,
    pub sections: Vec<SectionReport>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchRunReport {
    pub case_name: String,
    pub case_title: String,
    pub tag: String,
    pub pipeline: String,
    pub generated_at: String,
    pub mode: String,
    pub model: String,
    pub elapsed_secs: f64,
    pub source_language: Option<String>,
    pub metrics: RunMetrics,
    pub glossary: Vec<GlossaryPair>,
    pub chapters: Vec<ChapterReport>,
    pub compare_tag: Option<String>,
}

/// 将运行结果写出 `summary.json` + 人类可读的独立三栏对照 `report.html`。
pub fn write_run_artifacts(out_dir: &Path, report: &BenchRunReport) -> Result<()> {
    std::fs::create_dir_all(out_dir)?;
    let json = serde_json::to_string_pretty(report)?;
    std::fs::write(out_dir.join("summary.json"), &json)?;

    let html = render_html(report)?;
    std::fs::write(out_dir.join("report.html"), html)?;
    Ok(())
}

fn render_html(report: &BenchRunReport) -> Result<String> {
    // 防止 </script> 提前闭合内嵌 JSON
    let data_json = serde_json::to_string(report)?.replace("</", "<\\/");

    Ok(format!(
        r##"<!DOCTYPE html>
<html lang="zh-CN">
<head>
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>Bench Report · {title} [{tag}]</title>
  <style>
    :root {{
      --bg: #f6f3eb; --card: #fffdf7; --side: #efe9dc; --ink: #2c2419; --muted: #6c5d49;
      --border: #ddd3bf; --accent: #7c5c38; --ok: #2e6b3e; --warn: #9a6700; --err: #b42318;
      --mono: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
      --serif: "Noto Serif SC", "Songti SC", "PingFang SC", serif;
    }}
    body.dark {{
      --bg: #161513; --card: #1f1d1a; --side: #282521; --ink: #ece6db; --muted: #a69c8e;
      --border: #3a352e; --accent: #cfa06b; --ok: #59b370; --warn: #e0a73b; --err: #f06a60;
    }}
    * {{ box-sizing: border-box; }}
    body {{ margin: 0; background: var(--bg); color: var(--ink); font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; line-height: 1.65; }}
    .wrap {{ max-width: 1520px; margin: 0 auto; padding: 18px 20px 60px; }}
    .panel {{ background: var(--card); border: 1px solid var(--border); border-radius: 10px; padding: 16px 18px; margin-bottom: 14px; }}
    .row {{ display: flex; flex-wrap: wrap; gap: 10px; align-items: center; justify-content: space-between; }}
    h1 {{ margin: 0 0 6px; font-size: 20px; }}
    .meta {{ font-size: 12px; color: var(--muted); font-family: var(--mono); }}
    .pills {{ display: flex; flex-wrap: wrap; gap: 8px; margin-top: 10px; }}
    .pill {{ font-size: 12px; padding: 4px 10px; border-radius: 6px; background: var(--side); border: 1px solid var(--border); }}
    .pill.ok {{ color: var(--ok); border-color: var(--ok); }}
    .pill.warn {{ color: var(--warn); border-color: var(--warn); }}
    .pill.err {{ color: var(--err); border-color: var(--err); }}
    .controls {{ display: flex; flex-wrap: wrap; gap: 10px; align-items: center; }}
    button, select, input[type="search"] {{
      font-size: 13px; padding: 6px 12px; border-radius: 6px; border: 1px solid var(--border);
      background: var(--side); color: var(--ink); cursor: pointer;
    }}
    input[type="search"] {{ cursor: text; min-width: 220px; }}
    button.active {{ background: var(--accent); color: #fff; border-color: var(--accent); }}
    .ch-tabs {{ display: flex; flex-wrap: wrap; gap: 6px; margin-top: 10px; }}
    details {{ margin-top: 8px; }}
    summary {{ cursor: pointer; font-weight: 600; font-size: 13px; color: var(--accent); }}
    .gloss-grid {{ display: grid; grid-template-columns: repeat(auto-fill, minmax(260px, 1fr)); gap: 8px; margin-top: 10px; }}
    .gloss-item {{ font-size: 12px; padding: 8px 10px; background: var(--side); border: 1px solid var(--border); border-radius: 6px; white-space: pre-wrap; }}
    .sec-card {{ background: var(--card); border: 1px solid var(--border); border-radius: 10px; margin-bottom: 14px; overflow: hidden; }}
    .sec-head {{ background: var(--side); padding: 8px 14px; border-bottom: 1px solid var(--border); display: flex; flex-wrap: wrap; gap: 8px; justify-content: space-between; align-items: center; font-size: 12px; }}
    .sec-cols {{ display: grid; gap: 0; }}
    .sec-cols.cols-2 {{ grid-template-columns: 1fr 1fr; }}
    .sec-cols.cols-3 {{ grid-template-columns: 1fr 1fr 1fr; }}
    .sec-cols.cols-4 {{ grid-template-columns: 1fr 1fr 1fr 1fr; }}
    @media (max-width: 1024px) {{ .sec-cols.cols-2, .sec-cols.cols-3, .sec-cols.cols-4 {{ grid-template-columns: 1fr; }} }}
    .col {{ padding: 14px 16px; border-right: 1px solid var(--border); min-width: 0; }}
    .col:last-child {{ border-right: none; }}
    .col-title {{ font-size: 11px; font-weight: 700; text-transform: uppercase; letter-spacing: 0.04em; color: var(--muted); margin-bottom: 8px; }}
    .prose {{ font-family: var(--serif); font-size: 15px; line-height: 1.9; white-space: pre-wrap; word-break: break-word; }}
    .badges {{ display: flex; flex-wrap: wrap; gap: 6px; }}
    .badge {{ font-size: 11px; padding: 2px 7px; border-radius: 4px; font-family: var(--mono); }}
    .badge.err {{ background: rgba(180,35,24,.12); color: var(--err); border: 1px solid rgba(180,35,24,.35); }}
    .badge.warn {{ background: rgba(154,103,0,.12); color: var(--warn); border: 1px solid rgba(154,103,0,.35); }}
    .badge.ok {{ background: rgba(46,107,62,.12); color: var(--ok); border: 1px solid rgba(46,107,62,.35); }}
    .empty {{ text-align: center; padding: 40px; color: var(--muted); }}
  </style>
</head>
<body>
  <div class="wrap" id="app"></div>
  <script id="bench-data" type="application/json">{data_json}</script>
  <script>
    const DATA = JSON.parse(document.getElementById("bench-data").textContent);
    let activeChapter = 0;
    let onlyIssues = false;
    let searchTerm = "";
    let showRefFull = false;

    function esc(s) {{
      return (s || "").replace(/&/g,"&amp;").replace(/</g,"&lt;").replace(/>/g,"&gt;");
    }}

    function renderBadges(d, status) {{
      const items = [];
      if (status === "failed") items.push(`<span class="badge err">FAILED</span>`);
      if (d.unbalanced_quotes) items.push(`<span class="badge err">引号未闭合</span>`);
      if (d.romaji_honorifics.length) items.push(`<span class="badge err">罗马音敬称: ${{esc(d.romaji_honorifics.join(", "))}}</span>`);
      if (d.kana_leaks.length) items.push(`<span class="badge err">假名残留: ${{esc(d.kana_leaks.join(", "))}}</span>`);
      if (d.glossary_source_leaks.length) items.push(`<span class="badge err">术语原文残留: ${{esc(d.glossary_source_leaks.join("; "))}}</span>`);
      if (d.glossary_target_misses.length) items.push(`<span class="badge warn">未用约定译名: ${{esc(d.glossary_target_misses.join("; "))}}</span>`);
      if (d.colloquial_hints.length) items.push(`<span class="badge warn">偏强口语: ${{esc(d.colloquial_hints.join(", "))}}</span>`);
      if (!items.length) items.push(`<span class="badge ok">诊断通过 · 长度比 ${{d.length_ratio.toFixed(2)}}</span>`);
      else items.push(`<span class="badge">长度比 ${{d.length_ratio.toFixed(2)}}</span>`);
      return items.join("");
    }}

    function render() {{
      const m = DATA.metrics;
      const ch = DATA.chapters[activeChapter];
      const hasRef = ch && ch.sections.some(s => s.reference_slice);
      const hasBase = ch && ch.sections.some(s => s.baseline_text);
      const colCount = 2 + (hasRef ? 1 : 0) + (hasBase ? 1 : 0);

      const styleAndChar = DATA.glossary.filter(g => g.prompt_hint);
      const termPairs = DATA.glossary.filter(g => !g.prompt_hint);

      let secHtml = "";
      if (!ch || !ch.sections.length) {{
        secHtml = `<div class="panel empty">本章暂无 section 译文（可能是 --only bootstrap 模式）</div>`;
      }} else {{
        const filtered = ch.sections.filter(s => {{
          const d = s.diagnostics;
          const issues = (s.status === "failed" ? 1 : 0)
            + (d.unbalanced_quotes ? 1 : 0)
            + d.romaji_honorifics.length + d.kana_leaks.length
            + d.glossary_source_leaks.length + d.glossary_target_misses.length
            + d.colloquial_hints.length;
          if (onlyIssues && issues === 0) return false;
          if (searchTerm) {{
            const q = searchTerm.toLowerCase();
            return (s.source_text || "").toLowerCase().includes(q)
              || (s.translation_text || "").toLowerCase().includes(q)
              || (s.reference_slice || "").toLowerCase().includes(q);
          }}
          return true;
        }});

        if (!filtered.length) {{
          secHtml = `<div class="panel empty">没有匹配当前筛选条件的段落</div>`;
        }} else {{
          secHtml = filtered.map(s => `
            <article class="sec-card">
              <div class="sec-head">
                <span class="meta">#${{s.section_idx}} · ${{esc(s.section_id)}} · status=${{esc(s.status)}}</span>
                <div class="badges">${{renderBadges(s.diagnostics, s.status)}}</div>
              </div>
              <div class="sec-cols cols-${{colCount}}">
                <div class="col">
                  <div class="col-title">日文原文 (${{s.source_text.length}} 字)</div>
                  <div class="prose">${{esc(s.source_text)}}</div>
                </div>
                ${{hasRef ? `
                <div class="col">
                  <div class="col-title">人工参照译文（按章节比例切片对齐）</div>
                  <div class="prose">${{esc(s.reference_slice || "（无对应切片）")}}</div>
                </div>` : ""}}
                ${{hasBase ? `
                <div class="col">
                  <div class="col-title">对比基线 [${{esc(DATA.compare_tag || "baseline")}}]</div>
                  <div class="prose">${{esc(s.baseline_text || "（无）")}}</div>
                </div>` : ""}}
                <div class="col">
                  <div class="col-title">本次译文 [${{esc(DATA.tag)}}] (${{s.translation_text.length}} 字)</div>
                  <div class="prose">${{esc(s.translation_text || "（空译文）")}}</div>
                </div>
              </div>
            </article>
          `).join("");
        }}
      }}

      document.getElementById("app").innerHTML = `
        <header class="panel">
          <div class="row">
            <div>
              <h1>${{esc(DATA.case_title)}} <span style="font-weight:400;color:var(--accent)">[${{esc(DATA.tag)}}]</span></h1>
              <div class="meta">case=${{esc(DATA.case_name)}} · pipeline=${{esc(DATA.pipeline)}} · mode=${{esc(DATA.mode)}} · model=${{esc(DATA.model)}} · lang=${{esc(DATA.source_language || "unknown")}} · elapsed=${{DATA.elapsed_secs.toFixed(1)}}s · ${{esc(DATA.generated_at)}}</div>
            </div>
            <div class="controls">
              <button id="btn-theme">切换亮/暗</button>
            </div>
          </div>
          <div class="pills">
            <span class="pill">Sections: <b>${{m.translated_sections}}/${{m.total_sections}}</b></span>
            <span class="pill ${{m.failed_sections ? "err" : "ok"}}">Failed: <b>${{m.failed_sections}}</b></span>
            <span class="pill ${{m.unbalanced_quote_sections ? "err" : "ok"}}">引号未闭合: <b>${{m.unbalanced_quote_sections}}</b></span>
            <span class="pill ${{m.romaji_honorific_hits ? "err" : "ok"}}">罗马音敬称: <b>${{m.romaji_honorific_hits}}</b></span>
            <span class="pill ${{m.kana_leak_hits ? "err" : "ok"}}">假名残留: <b>${{m.kana_leak_hits}}</b></span>
            <span class="pill ${{m.glossary_source_leak_hits ? "err" : "ok"}}">术语原词残留: <b>${{m.glossary_source_leak_hits}}</b></span>
            <span class="pill ${{m.glossary_target_miss_hits ? "warn" : "ok"}}">Glossary 未命中: <b>${{m.glossary_target_miss_hits}}</b></span>
            <span class="pill ${{m.colloquial_hint_hits ? "warn" : "ok"}}">偏强口语提示: <b>${{m.colloquial_hint_hits}}</b></span>
            <span class="pill">平均字数比: <b>${{m.avg_length_ratio.toFixed(2)}}</b></span>
          </div>

          <details>
            <summary>展开查看本次 Bootstrap 产物（文风 / 角色 Voice / 术语表 共 ${{DATA.glossary.length}} 条）</summary>
            <div class="gloss-grid">
              ${{styleAndChar.map(g => `<div class="gloss-item"><b>[${{esc(g.term_type)}}]</b>\n${{esc(g.prompt_hint)}}</div>`).join("")}}
            </div>
            <div class="gloss-grid">
              ${{termPairs.map(g => `<div class="gloss-item"><b>[${{esc(g.term_type)}}]</b> ${{esc(g.source_term)}} → <b>${{esc(g.target_term)}}</b></div>`).join("")}}
            </div>
          </details>
        </header>

        <section class="panel">
          <div class="row">
            <div class="controls">
              <input id="search" type="search" placeholder="搜索原文 / 译文 / 参照关键词..." value="${{esc(searchTerm)}}" />
              <button id="btn-issues" class="${{onlyIssues ? "active" : ""}}">只看有告警段落</button>
              ${{ch && ch.reference_full_text ? `<button id="btn-ref-full" class="${{showRefFull ? "active" : ""}}">查看参照整章原文</button>` : ""}}
            </div>
            <div class="meta">当前章节：${{ch ? esc(ch.title) + " (" + esc(ch.status) + ")" : "无"}}</div>
          </div>
          <div class="ch-tabs">
            ${{DATA.chapters.map((c, i) => `<button class="ch-tab ${{i === activeChapter ? "active" : ""}}" data-idx="${{i}}">Ch.${{c.chapter_idx}} ${{esc(c.title)}} (${{c.sections.length}})</button>`).join("")}}
          </div>
          ${{showRefFull && ch && ch.reference_full_text ? `<div class="prose" style="margin-top:12px;padding:12px;background:var(--side);border-radius:8px;max-height:420px;overflow:auto;">${{esc(ch.reference_full_text)}}</div>` : ""}}
        </section>

        ${{secHtml}}
      `;

      document.getElementById("btn-theme").onclick = () => document.body.classList.toggle("dark");
      document.getElementById("btn-issues").onclick = () => {{ onlyIssues = !onlyIssues; render(); }};
      const refBtn = document.getElementById("btn-ref-full");
      if (refBtn) refBtn.onclick = () => {{ showRefFull = !showRefFull; render(); }};
      const searchEl = document.getElementById("search");
      searchEl.oninput = (e) => {{ searchTerm = e.target.value; render(); }};
      document.querySelectorAll(".ch-tab").forEach(b => {{
        b.onclick = () => {{ activeChapter = Number(b.dataset.idx); showRefFull = false; render(); }};
      }});
    }}

    render();
  </script>
</body>
</html>
"##,
        title = report.case_title,
        tag = report.tag,
        data_json = data_json,
    ))
}

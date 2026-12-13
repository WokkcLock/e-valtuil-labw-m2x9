use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;

use crate::align::AlignedUnit;
use crate::judge::{JudgeSummary, UnitJudgeResult};
use crate::metrics::{GlossaryPair, RunMetrics, SectionDiagnostics};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlignedUnitReport {
    pub unit: AlignedUnit,
    pub judge: Option<UnitJudgeResult>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SectionReport {
    pub section_idx: i64,
    pub section_id: String,
    pub status: String,
    pub source_text: String,
    pub translation_text: String,
    pub reference_slice: Option<String>,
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
    /// 精确小节对齐（或整章/段兜底）单元，供人工精读与裁判扣分逐条展示
    #[serde(default)]
    pub aligned_units: Vec<AlignedUnitReport>,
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
    #[serde(default)]
    pub judge: Option<JudgeSummary>,
    pub glossary: Vec<GlossaryPair>,
    pub chapters: Vec<ChapterReport>,
    pub compare_tag: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LeaderboardRow {
    pub profile: String,
    pub case_name: String,
    pub pipeline: String,
    pub tag: String,
    pub model: String,
    pub elapsed_secs: f64,
    pub hard_score: f64,
    pub metrics: RunMetrics,
    pub judge: Option<JudgeSummary>,
    /// 相对于 `runs/` 目录的 `report.html` 路径，方便在排行榜页面直接点击跳转
    pub report_rel_path: String,
}

/// 将运行结果写出 `summary.json` + 人类可读的独立对照与裁判扣分 `report.html`。
pub fn write_run_artifacts(out_dir: &Path, report: &BenchRunReport) -> Result<()> {
    std::fs::create_dir_all(out_dir)?;
    let json = serde_json::to_string_pretty(report)?;
    std::fs::write(out_dir.join("summary.json"), &json)?;

    let html = render_report_html(report)?;
    std::fs::write(out_dir.join("report.html"), html)?;
    Ok(())
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// 批量跑完后生成多流水线汇总排行榜 `runs/leaderboard-<ts>.html` + `runs/latest-leaderboard.html`。
pub fn write_leaderboard_artifacts(
    runs_dir: &Path,
    batch_ts: &str,
    rows: &[LeaderboardRow],
) -> Result<std::path::PathBuf> {
    std::fs::create_dir_all(runs_dir)?;
    let mut sorted = rows.to_vec();
    // 排序优先：MQM 总分（降序）→ Hard 分（降序）
    sorted.sort_by(|a, b| {
        let sa = a
            .judge
            .as_ref()
            .map(|j| j.mqm_total)
            .unwrap_or(a.hard_score);
        let sb = b
            .judge
            .as_ref()
            .map(|j| j.mqm_total)
            .unwrap_or(b.hard_score);
        sb.partial_cmp(&sa).unwrap_or(std::cmp::Ordering::Equal)
    });

    let data_json = serde_json::to_string(&sorted)?.replace("</", "<\\/");
    let batch_ts_esc = escape_html(batch_ts);
    let html = format!(
        r##"<!DOCTYPE html>
<html lang="zh-CN">
<head>
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>Bench Leaderboard · {batch_ts_esc}</title>
  <style>
    :root {{
      --bg: #f6f3eb; --card: #fffdf7; --side: #efe9dc; --ink: #2c2419; --muted: #6c5d49;
      --border: #ddd3bf; --accent: #7c5c38; --ok: #2e6b3e; --warn: #9a6700; --err: #b42318;
      --mono: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
    }}
    body.dark {{
      --bg: #161513; --card: #1f1d1a; --side: #282521; --ink: #ece6db; --muted: #a69c8e;
      --border: #3a352e; --accent: #cfa06b; --ok: #59b370; --warn: #e0a73b; --err: #f06a60;
    }}
    * {{ box-sizing: border-box; }}
    body {{ margin: 0; background: var(--bg); color: var(--ink); font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; line-height: 1.5; }}
    .wrap {{ max-width: 1620px; margin: 0 auto; padding: 20px; }}
    .panel {{ background: var(--card); border: 1px solid var(--border); border-radius: 10px; padding: 16px 18px; margin-bottom: 14px; }}
    .row {{ display: flex; flex-wrap: wrap; gap: 10px; align-items: center; justify-content: space-between; }}
    h1 {{ margin: 0 0 4px; font-size: 20px; }}
    .meta {{ font-size: 12px; color: var(--muted); font-family: var(--mono); }}
    button {{ font-size: 13px; padding: 6px 12px; border-radius: 6px; border: 1px solid var(--border); background: var(--side); color: var(--ink); cursor: pointer; }}
    .table-wrap {{ overflow-x: auto; }}
    table {{ width: 100%; border-collapse: collapse; font-size: 13px; }}
    th, td {{ padding: 10px 10px; border-bottom: 1px solid var(--border); text-align: left; white-space: nowrap; }}
    th {{ background: var(--side); font-size: 12px; color: var(--muted); font-weight: 600; }}
    .num {{ font-family: var(--mono); text-align: right; }}
    .score {{ font-family: var(--mono); font-weight: 700; font-size: 14px; }}
    .ok {{ color: var(--ok); }} .warn {{ color: var(--warn); }} .err {{ color: var(--err); }}
    a {{ color: var(--accent); text-decoration: none; font-weight: 600; }}
    a:hover {{ text-decoration: underline; }}
    .tag {{ font-family: var(--mono); font-size: 11px; padding: 2px 6px; border-radius: 4px; background: var(--side); border: 1px solid var(--border); }}
  </style>
</head>
<body>
  <div class="wrap">
    <div class="panel">
      <div class="row">
        <div>
          <h1>翻译流水线多组评测排行榜</h1>
          <div class="meta">batch={batch_ts_esc} · 按 MQM 总分（未开裁判时按硬规则分）降序排列</div>
        </div>
        <button onclick="document.body.classList.toggle('dark')">切换亮/暗</button>
      </div>
    </div>
    <div class="panel table-wrap">
      <table>
        <thead>
          <tr>
            <th>#</th>
            <th>Pipeline / Tag</th>
            <th>Case</th>
            <th>翻译模型</th>
            <th class="num">MQM 总分</th>
            <th class="num">Pen/1k</th>
            <th class="num">C/M/m</th>
            <th class="num">准确</th>
            <th class="num">语域</th>
            <th class="num">文风</th>
            <th class="num">专名</th>
            <th class="num">格式</th>
            <th class="num">硬规则分</th>
            <th class="num">vs 基线</th>
            <th class="num">vs 人工</th>
            <th class="num">失败/标点/假名/漏词/照抄/复读</th>
            <th class="num">耗时</th>
            <th>详情报告</th>
          </tr>
        </thead>
        <tbody id="rows"></tbody>
      </table>
    </div>
  </div>
  <script id="lb-data" type="application/json">{data_json}</script>
  <script>
    const ROWS = JSON.parse(document.getElementById("lb-data").textContent);
    const esc = s => String(s || "").replace(/&/g,"&amp;").replace(/</g,"&lt;").replace(/>/g,"&gt;").replace(/"/g,"&quot;");
    const fmt = v => (v === null || v === undefined || Number.isNaN(v)) ? "—" : Number(v).toFixed(1);
    const fmtPairwise = pw => pw
      ? `${{Number(pw.effective_win_rate || 0).toFixed(0)}}% (${{pw.wins || 0}}/${{pw.ties || 0}}/${{pw.losses || 0}})`
      : "—";
    const cls = v => v >= 90 ? "ok" : (v >= 75 ? "warn" : "err");
    document.getElementById("rows").innerHTML = ROWS.map((r, i) => {{
      const j = r.judge;
      const m = r.metrics || {{}};
      const punctHits = Math.max(m.unbalanced_punct_hits || 0, m.unbalanced_quote_sections || 0);
      const copyCnt = m.copy_suspect_sections || 0;
      const repeatCnt = m.repeat_suspect_sections || 0;
      const pen1k = j ? fmt(j.penalty_per_1k ?? 0) : "—";
      const cmm = j ? `${{j.critical_count || 0}}/${{j.major_count || 0}}/${{j.minor_count || 0}}` : "—";
      const pwBase = fmtPairwise(j && j.pairwise);
      const pwRef = fmtPairwise(j && j.pairwise_vs_ref);
      return `<tr>
        <td class="num"><b>${{i + 1}}</b></td>
        <td><span class="tag">${{esc(r.pipeline)}}</span> <b>${{esc(r.tag)}}</b></td>
        <td>${{esc(r.case_name)}}</td>
        <td class="meta">${{esc(r.model)}}</td>
        <td class="num score ${{j ? cls(j.mqm_total) : ""}}">${{j ? fmt(j.mqm_total) : "未开裁判"}}</td>
        <td class="num meta">${{pen1k}}</td>
        <td class="num meta">${{cmm}}</td>
        <td class="num">${{j ? fmt(j.by_dimension.accuracy) : "—"}}</td>
        <td class="num">${{j ? fmt(j.by_dimension.voice) : "—"}}</td>
        <td class="num">${{j ? fmt(j.by_dimension.style) : "—"}}</td>
        <td class="num">${{j ? fmt(j.by_dimension.terminology) : "—"}}</td>
        <td class="num">${{j ? fmt(j.by_dimension.format) : "—"}}</td>
        <td class="num score ${{cls(r.hard_score)}}">${{fmt(r.hard_score)}}</td>
        <td class="num">${{pwBase}}</td>
        <td class="num">${{pwRef}}</td>
        <td class="num meta">${{m.failed_sections || 0}}/${{punctHits}}/${{m.kana_leak_hits || 0}}/${{m.glossary_target_miss_hits || 0}}/${{copyCnt}}/${{repeatCnt}}</td>
        <td class="num meta">${{Number(r.elapsed_secs || 0).toFixed(1)}}s</td>
        <td><a href="${{esc(r.report_rel_path)}}">打开对照报告 →</a></td>
      </tr>`;
    }}).join("");
  </script>
</body>
</html>
"##
    );

    let ts_path = runs_dir.join(format!("leaderboard-{batch_ts}.html"));
    std::fs::write(&ts_path, &html)?;
    std::fs::write(runs_dir.join("latest-leaderboard.html"), &html)?;
    Ok(ts_path)
}

fn render_report_html(report: &BenchRunReport) -> Result<String> {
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
    button, input[type="search"] {{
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
    .judge-box {{ padding: 12px 16px; border-top: 1px solid var(--border); background: var(--side); font-size: 12px; }}
    .err-item {{ padding: 6px 10px; margin-top: 6px; border-radius: 6px; background: var(--card); border: 1px solid var(--border); }}
    .empty {{ text-align: center; padding: 40px; color: var(--muted); }}
  </style>
</head>
<body>
  <div class="wrap" id="app"></div>
  <script id="bench-data" type="application/json">{data_json}</script>
  <script>
    const DATA = JSON.parse(document.getElementById("bench-data").textContent);
    let activeChapter = 0;
    let viewMode = "aligned"; // "aligned" (精确小节+裁判) | "sections" (底层 section 诊断)
    let onlyIssues = false;
    let searchTerm = "";
    let showRefFull = false;

    function esc(s) {{
      return String(s || "").replace(/&/g,"&amp;").replace(/</g,"&lt;").replace(/>/g,"&gt;").replace(/"/g,"&quot;");
    }}

    function scoreCls(v) {{ return v >= 90 ? "ok" : (v >= 75 ? "warn" : "err"); }}

    function renderBadges(d, status) {{
      const items = [];
      const diag = d || {{}};
      const unbalPunct = Array.isArray(diag.unbalanced_punctuation) ? diag.unbalanced_punctuation : [];
      const romaji = Array.isArray(diag.romaji_honorifics) ? diag.romaji_honorifics : [];
      const kana = Array.isArray(diag.kana_leaks) ? diag.kana_leaks : [];
      const srcLeaks = Array.isArray(diag.glossary_source_leaks) ? diag.glossary_source_leaks : [];
      const tgtMisses = Array.isArray(diag.glossary_target_misses) ? diag.glossary_target_misses : [];
      const colloquial = Array.isArray(diag.colloquial_hints) ? diag.colloquial_hints : [];
      const lenRatio = Number(diag.length_ratio || 0);

      if (status === "failed") items.push(`<span class="badge err">FAILED</span>`);
      if (unbalPunct.length) items.push(`<span class="badge err">标点未闭合: ${{esc(unbalPunct.join(" "))}}</span>`);
      else if (diag.unbalanced_quotes) items.push(`<span class="badge err">引号未闭合</span>`);
      if (diag.copy_suspect) items.push(`<span class="badge err">照抄嫌疑</span>`);
      if (diag.repeat_suspect) items.push(`<span class="badge err">复读嫌疑</span>`);
      if (romaji.length) items.push(`<span class="badge err">罗马音敬称: ${{esc(romaji.join(", "))}}</span>`);
      if (kana.length) items.push(`<span class="badge err">假名残留: ${{esc(kana.join(", "))}}</span>`);
      if (srcLeaks.length) items.push(`<span class="badge err">术语原文残留: ${{esc(srcLeaks.join("; "))}}</span>`);
      if (tgtMisses.length) items.push(`<span class="badge warn">未用约定译名: ${{esc(tgtMisses.join("; "))}}</span>`);
      if (colloquial.length) items.push(`<span class="badge warn">偏强口语: ${{esc(colloquial.join(", "))}}</span>`);
      if (!items.length) items.push(`<span class="badge ok">硬规则通过 · 长度比 ${{lenRatio.toFixed(2)}}</span>`);
      else items.push(`<span class="badge">长度比 ${{lenRatio.toFixed(2)}}</span>`);
      return items.join("");
    }}

    function renderPairwiseLine(pw, label) {{
      if (!pw) return "";
      const clsName = pw.winner === "candidate" ? "ok" : (pw.winner === "baseline" ? "err" : "warn");
      return `<div style="margin-bottom:6px;"><span class="badge ${{clsName}}">${{esc(label)}}: ${{esc(pw.winner)}} (正:${{esc(pw.forward_pick)}} / 反:${{esc(pw.reverse_pick)}})</span> ${{esc(pw.rationale)}}</div>`;
    }}

    function renderJudgeErrors(j) {{
      if (!j) return "";
      const pwHtml = renderPairwiseLine(j.pairwise, "vs 基线")
        + renderPairwiseLine(j.pairwise_vs_ref, "vs 人工");
      const errs = Array.isArray(j.errors) ? j.errors : [];
      const errHtml = errs.length
        ? errs.map(e => `
            <div class="err-item">
              <span class="badge ${{e.severity==='critical'||e.severity==='major'?'err':'warn'}}">${{esc(e.severity)}} · ${{esc(e.dimension)}}</span>
              <b>${{esc(e.reason)}}</b>
              ${{e.candidate_quote ? `<div class="meta" style="margin-top:3px;">待测: 「${{esc(e.candidate_quote)}}」${{e.source_quote ? ` ｜ 原文/参照: 「${{esc(e.source_quote)}}」` : ""}}</div>` : ""}}
              ${{e.suggestion ? `<div style="color:var(--ok);margin-top:2px;">建议: ${{esc(e.suggestion)}}</div>` : ""}}
            </div>`).join("")
        : `<span class="badge ok">本段裁判无扣分项</span>`;
      return `<div class="judge-box">
        ${{pwHtml}}
        <div class="meta">MQM 得分: <b>${{Number(j.mqm_score || 0).toFixed(1)}}</b> (总扣分 -${{Number(j.penalty_total || 0).toFixed(1)}} / ${{j.source_chars || 0}} 原文字) ${{j.brief_comment ? "· " + esc(j.brief_comment) : ""}}</div>
        ${{errHtml}}
      </div>`;
    }}

    function renderAlignedBody(ch) {{
      const units = ch.aligned_units || [];
      if (!units.length) return `<div class="panel empty">本章暂无对齐评测单元</div>`;
      const hasRef = units.some(u => u.unit.reference_text);
      const hasBase = units.some(u => u.unit.baseline_text);
      const colCount = 2 + (hasRef ? 1 : 0) + (hasBase ? 1 : 0);

      const filtered = units.filter(u => {{
        if (onlyIssues && (!u.judge || u.judge.errors.length === 0)) return false;
        if (searchTerm) {{
          const q = searchTerm.toLowerCase();
          return (u.unit.source_text || "").toLowerCase().includes(q)
            || (u.unit.translation_text || "").toLowerCase().includes(q)
            || (u.unit.reference_text || "").toLowerCase().includes(q);
        }}
        return true;
      }});
      if (!filtered.length) return `<div class="panel empty">没有匹配当前筛选条件的对齐单元</div>`;

      return filtered.map(item => {{
        const u = item.unit;
        const j = item.judge;
        const scoreBadge = j
          ? `<span class="badge ${{scoreCls(j.mqm_score)}}">MQM ${{j.mqm_score.toFixed(1)}} (${{j.errors.length}} 项扣分)</span>`
          : `<span class="badge">对齐模式: ${{esc(u.align_mode)}}</span>`;
        return `
          <article class="sec-card">
            <div class="sec-head">
              <span class="meta"><b>${{esc(u.label)}}</b> · 原文 ${{u.source_text.length}} 字 · 译文 ${{u.translation_text.length}} 字</span>
              <div class="badges">${{scoreBadge}}</div>
            </div>
            <div class="sec-cols cols-${{colCount}}">
              <div class="col">
                <div class="col-title">日文原文</div>
                <div class="prose">${{esc(u.source_text)}}</div>
              </div>
              ${{hasRef ? `
              <div class="col">
                <div class="col-title">人工参照译文（1:1 精确对齐）</div>
                <div class="prose">${{esc(u.reference_text || "（无）")}}</div>
              </div>` : ""}}
              ${{hasBase ? `
              <div class="col">
                <div class="col-title">对比基线 [${{esc(DATA.compare_tag || "baseline")}}]</div>
                <div class="prose">${{esc(u.baseline_text || "（无）")}}</div>
              </div>` : ""}}
              <div class="col">
                <div class="col-title">本次译文 [${{esc(DATA.pipeline)}} / ${{esc(DATA.tag)}}]</div>
                <div class="prose">${{esc(u.translation_text || "（空译文）")}}</div>
              </div>
            </div>
            ${{renderJudgeErrors(j)}}
          </article>`;
      }}).join("");
    }}

    function renderSectionsBody(ch) {{
      if (!ch.sections.length) return `<div class="panel empty">本章暂无 section 译文</div>`;
      const hasRef = ch.sections.some(s => s.reference_slice);
      const hasBase = ch.sections.some(s => s.baseline_text);
      const colCount = 2 + (hasRef ? 1 : 0) + (hasBase ? 1 : 0);

      const filtered = ch.sections.filter(s => {{
        const d = s.diagnostics || {{}};
        const unbalPunctLen = Array.isArray(d.unbalanced_punctuation) ? d.unbalanced_punctuation.length : 0;
        const issues = (s.status === "failed" ? 1 : 0)
          + Math.max(unbalPunctLen, d.unbalanced_quotes ? 1 : 0)
          + (d.copy_suspect ? 1 : 0)
          + (d.repeat_suspect ? 1 : 0)
          + (d.romaji_honorifics || []).length + (d.kana_leaks || []).length
          + (d.glossary_source_leaks || []).length + (d.glossary_target_misses || []).length
          + (d.colloquial_hints || []).length;
        if (onlyIssues && issues === 0) return false;
        if (searchTerm) {{
          const q = searchTerm.toLowerCase();
          return (s.source_text || "").toLowerCase().includes(q)
            || (s.translation_text || "").toLowerCase().includes(q)
            || (s.reference_slice || "").toLowerCase().includes(q);
        }}
        return true;
      }});
      if (!filtered.length) return `<div class="panel empty">没有匹配当前筛选条件的段落</div>`;

      return filtered.map(s => `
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
              <div class="col-title">参照译文切片</div>
              <div class="prose">${{esc(s.reference_slice || "（无）")}}</div>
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
        </article>`).join("");
    }}

    function render() {{
      const m = DATA.metrics;
      const j = DATA.judge;
      const ch = DATA.chapters[activeChapter];
      const styleAndChar = DATA.glossary.filter(g => g.prompt_hint);
      const termPairs = DATA.glossary.filter(g => !g.prompt_hint);

      const judgePills = j ? `
        <div class="pills">
          <span class="pill ${{scoreCls(j.mqm_total)}}"><b>MQM 总分: ${{Number(j.mqm_total || 0).toFixed(1)}}</b> (${{esc(j.judge_model)}} · ${{esc(j.judge_version)}})</span>
          <span class="pill">Pen/1k: <b>${{Number(j.penalty_per_1k ?? 0).toFixed(1)}}</b></span>
          <span class="pill">准确: <b>${{Number(j.by_dimension.accuracy || 0).toFixed(1)}}</b></span>
          <span class="pill">语域: <b>${{Number(j.by_dimension.voice || 0).toFixed(1)}}</b></span>
          <span class="pill">文风: <b>${{Number(j.by_dimension.style || 0).toFixed(1)}}</b></span>
          <span class="pill">专名: <b>${{Number(j.by_dimension.terminology || 0).toFixed(1)}}</b></span>
          <span class="pill">格式: <b>${{Number(j.by_dimension.format || 0).toFixed(1)}}</b></span>
          <span class="pill">C/M/m: <b>${{j.critical_count || 0}}/${{j.major_count || 0}}/${{j.minor_count || 0}}</b> (${{j.evaluated_units || 0}} 单元)</span>
          ${{j.pairwise ? `<span class="pill ok">vs 基线 (${{esc(j.pairwise.baseline_tag)}}): <b>${{Number(j.pairwise.effective_win_rate || 0).toFixed(1)}}%</b> (${{j.pairwise.wins || 0}}/${{j.pairwise.ties || 0}}/${{j.pairwise.losses || 0}})</span>` : ""}}
          ${{j.pairwise_vs_ref ? `<span class="pill ok">vs 人工: <b>${{Number(j.pairwise_vs_ref.effective_win_rate || 0).toFixed(1)}}%</b> (${{j.pairwise_vs_ref.wins || 0}}/${{j.pairwise_vs_ref.ties || 0}}/${{j.pairwise_vs_ref.losses || 0}})</span>` : ""}}
        </div>` : "";

      const punctHits = Math.max(m.unbalanced_punct_hits || 0, m.unbalanced_quote_sections || 0);
      const copyCnt = m.copy_suspect_sections || 0;
      const repeatCnt = m.repeat_suspect_sections || 0;

      const bodyHtml = !ch
        ? `<div class="panel empty">暂无章节内容</div>`
        : (viewMode === "aligned" ? renderAlignedBody(ch) : renderSectionsBody(ch));

      document.getElementById("app").innerHTML = `
        <header class="panel">
          <div class="row">
            <div>
              <h1>${{esc(DATA.case_title)}} <span style="font-weight:400;color:var(--accent)">[${{esc(DATA.pipeline)}} · ${{esc(DATA.tag)}}]</span></h1>
              <div class="meta">case=${{esc(DATA.case_name)}} · pipeline=${{esc(DATA.pipeline)}} · mode=${{esc(DATA.mode)}} · model=${{esc(DATA.model)}} · lang=${{esc(DATA.source_language || "unknown")}} · elapsed=${{DATA.elapsed_secs.toFixed(1)}}s · ${{esc(DATA.generated_at)}}</div>
            </div>
            <div class="controls">
              <button id="btn-theme">切换亮/暗</button>
            </div>
          </div>
          ${{judgePills}}
          <div class="pills">
            <span class="pill ${{scoreCls(m.hard_score)}}"><b>硬规则分: ${{Number(m.hard_score || 0).toFixed(1)}}</b></span>
            <span class="pill">Sections: <b>${{m.translated_sections || 0}}/${{m.total_sections || 0}}</b></span>
            <span class="pill ${{m.failed_sections ? "err" : "ok"}}">Failed: <b>${{m.failed_sections || 0}}</b></span>
            <span class="pill ${{punctHits ? "err" : "ok"}}">标点未闭合: <b>${{punctHits}}</b></span>
            <span class="pill ${{copyCnt ? "err" : "ok"}}">照抄: <b>${{copyCnt}}</b></span>
            <span class="pill ${{repeatCnt ? "err" : "ok"}}">复读: <b>${{repeatCnt}}</b></span>
            <span class="pill ${{m.romaji_honorific_hits ? "err" : "ok"}}">罗马音敬称: <b>${{m.romaji_honorific_hits || 0}}</b></span>
            <span class="pill ${{m.kana_leak_hits ? "err" : "ok"}}">假名残留: <b>${{m.kana_leak_hits || 0}}</b></span>
            <span class="pill ${{m.glossary_source_leak_hits ? "err" : "ok"}}">术语原词残留: <b>${{m.glossary_source_leak_hits || 0}}</b></span>
            <span class="pill ${{m.glossary_target_miss_hits ? "warn" : "ok"}}">必考词未命中: <b>${{m.glossary_target_miss_hits || 0}}</b></span>
            <span class="pill ${{m.colloquial_hint_hits ? "warn" : "ok"}}">偏强口语提示: <b>${{m.colloquial_hint_hits || 0}}</b></span>
          </div>

          <details>
            <summary>展开查看本次 Bootstrap / Glossary 产物（共 ${{DATA.glossary.length}} 条）</summary>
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
              <button id="btn-view-aligned" class="${{viewMode === "aligned" ? "active" : ""}}">精确小节对照 & 裁判</button>
              <button id="btn-view-sections" class="${{viewMode === "sections" ? "active" : ""}}">底层 Section 诊断</button>
              <input id="search" type="search" placeholder="搜索原文 / 译文 / 参照关键词..." value="${{esc(searchTerm)}}" />
              <button id="btn-issues" class="${{onlyIssues ? "active" : ""}}">只看有告警项</button>
              ${{ch && ch.reference_full_text ? `<button id="btn-ref-full" class="${{showRefFull ? "active" : ""}}">查看参照整章</button>` : ""}}
            </div>
            <div class="meta">当前章节：${{ch ? esc(ch.title) + " (" + esc(ch.status) + ")" : "无"}}</div>
          </div>
          <div class="ch-tabs">
            ${{DATA.chapters.map((c, i) => `<button class="ch-tab ${{i === activeChapter ? "active" : ""}}" data-idx="${{i}}">Ch.${{c.chapter_idx}} ${{esc(c.title)}} (${{(c.aligned_units||[]).length}}小节 / ${{c.sections.length}}段)</button>`).join("")}}
          </div>
          ${{showRefFull && ch && ch.reference_full_text ? `<div class="prose" style="margin-top:12px;padding:12px;background:var(--side);border-radius:8px;max-height:420px;overflow:auto;">${{esc(ch.reference_full_text)}}</div>` : ""}}
        </section>

        ${{bodyHtml}}
      `;

      document.getElementById("btn-theme").onclick = () => document.body.classList.toggle("dark");
      document.getElementById("btn-view-aligned").onclick = () => {{ viewMode = "aligned"; render(); }};
      document.getElementById("btn-view-sections").onclick = () => {{ viewMode = "sections"; render(); }};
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
        title = escape_html(&report.case_title),
        tag = escape_html(&report.tag),
        data_json = data_json,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::align::AlignedUnit;
    use crate::judge::{
        DimensionScores, MqmDimension, MqmError, MqmSeverity, PairwiseSummary, PairwiseUnitOutcome,
        PairwiseWinner, UnitJudgeResult,
    };
    use uuid::Uuid;

    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new(prefix: &str) -> Self {
            let path = std::env::temp_dir().join(format!("{}_{}", prefix, Uuid::now_v7()));
            std::fs::create_dir_all(&path).expect("create temp test dir");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn sample_report() -> BenchRunReport {
        BenchRunReport {
            case_name: "shoshimin".into(),
            case_title: "小市民シリーズ".into(),
            tag: "v2-test".into(),
            pipeline: "bootstrap_qa".into(),
            generated_at: "2026-12-13 12:00:00".into(),
            mode: "live".into(),
            model: "mock/model".into(),
            elapsed_secs: 9.5,
            source_language: Some("Japanese".into()),
            metrics: RunMetrics {
                total_sections: 4,
                translated_sections: 3,
                failed_sections: 1,
                total_source_chars: 1200,
                missing_source_chars: 120,
                unbalanced_quote_sections: 1,
                unbalanced_punct_hits: 2,
                copy_suspect_sections: 1,
                repeat_suspect_sections: 1,
                romaji_honorific_hits: 0,
                kana_leak_hits: 1,
                glossary_source_leak_hits: 0,
                glossary_target_miss_hits: 1,
                colloquial_hint_hits: 0,
                avg_length_ratio: 0.95,
                hard_score: 76.4,
            },
            judge: Some(JudgeSummary {
                judge_version: "mqm_lit_v2".into(),
                judge_provider: "mock".into(),
                judge_model: "judge-v2".into(),
                evaluated_units: 1,
                total_source_chars: 1000,
                mqm_total: 94.0,
                penalty_per_1k: 6.0,
                by_dimension: DimensionScores {
                    accuracy: 95.0,
                    voice: 99.0,
                    style: 100.0,
                    terminology: 100.0,
                    format: 100.0,
                },
                critical_count: 0,
                major_count: 1,
                minor_count: 1,
                pairwise: Some(PairwiseSummary {
                    baseline_tag: "v1-base".into(),
                    total_units: 2,
                    wins: 1,
                    ties: 1,
                    losses: 0,
                    effective_win_rate: 75.0,
                }),
                pairwise_vs_ref: Some(PairwiseSummary {
                    baseline_tag: "reference".into(),
                    total_units: 2,
                    wins: 1,
                    ties: 0,
                    losses: 1,
                    effective_win_rate: 50.0,
                }),
            }),
            glossary: vec![],
            chapters: vec![ChapterReport {
                chapter_idx: 0,
                title: "第一章".into(),
                status: "translated".into(),
                reference_title: Some("第一章".into()),
                reference_full_text: Some("人工参照".into()),
                aligned_units: vec![AlignedUnitReport {
                    unit: AlignedUnit {
                        unit_idx: 0,
                        label: "小节 1".into(),
                        chapter_idx: 0,
                        source_text: "原文".into(),
                        reference_text: Some("人工参照".into()),
                        translation_text: "译文".into(),
                        baseline_text: Some("基线译文".into()),
                        align_mode: "subsection".into(),
                    },
                    judge: Some(UnitJudgeResult {
                        source_chars: 1000,
                        mqm_score: 94.0,
                        penalty_total: 6.0,
                        errors: vec![MqmError {
                            dimension: MqmDimension::Accuracy,
                            severity: MqmSeverity::Major,
                            source_quote: "原文".into(),
                            candidate_quote: "译文".into(),
                            reason: "语义偏差".into(),
                            suggestion: "修正".into(),
                        }],
                        brief_comment: "整体良好".into(),
                        pairwise: Some(PairwiseUnitOutcome {
                            winner: PairwiseWinner::Candidate,
                            forward_pick: "A".into(),
                            reverse_pick: "B".into(),
                            rationale: "比基线更自然".into(),
                        }),
                        pairwise_vs_ref: Some(PairwiseUnitOutcome {
                            winner: PairwiseWinner::Tie,
                            forward_pick: "A".into(),
                            reverse_pick: "A".into(),
                            rationale: "与人工参照不相上下 <script>alert(1)</script>".into(),
                        }),
                    }),
                }],
                sections: vec![SectionReport {
                    section_idx: 0,
                    section_id: "sec_0".into(),
                    status: "translated".into(),
                    source_text: "原文".into(),
                    translation_text: "译文".into(),
                    reference_slice: Some("人工".into()),
                    baseline_text: Some("基线".into()),
                    diagnostics: SectionDiagnostics {
                        length_ratio: 1.0,
                        unbalanced_quotes: true,
                        unbalanced_punctuation: vec!["「」".into(), "（）".into()],
                        copy_suspect: true,
                        repeat_suspect: true,
                        romaji_honorifics: vec![],
                        kana_leaks: vec![],
                        glossary_source_leaks: vec![],
                        glossary_target_misses: vec![],
                        colloquial_hints: vec![],
                    },
                }],
            }],
            compare_tag: Some("v1-base".into()),
        }
    }

    #[test]
    fn render_report_html_and_leaderboard_surface_pen_cmm_vs_ref_and_hard_diagnostics() {
        let report = sample_report();
        let html = render_report_html(&report).expect("render report html");
        assert!(html.starts_with("<!DOCTYPE html>"));
        assert!(html.contains("Pen/1k"), "report.html should surface Pen/1k");
        assert!(html.contains("C/M/m"), "report.html should surface C/M/m");
        assert!(html.contains("vs 基线"), "report.html should surface vs 基线");
        assert!(html.contains("vs 人工"), "report.html should surface vs 人工");
        assert!(
            html.contains("pairwise_vs_ref"),
            "report.html should render pairwise_vs_ref"
        );
        assert!(
            html.contains("unbalanced_punctuation"),
            "report.html should render unbalanced_punctuation"
        );
        assert!(
            html.contains("copy_suspect") && html.contains("照抄"),
            "report.html should surface copy_suspect / 照抄"
        );
        assert!(
            html.contains("repeat_suspect") && html.contains("复读"),
            "report.html should surface repeat_suspect / 复读"
        );
        assert!(
            !html.contains("<script>alert(1)</script>"),
            "embedded JSON must escape </script>"
        );

        let tmp = TempDir::new("elab_bench_leaderboard");
        let row = LeaderboardRow {
            profile: "profiles/demo.toml".into(),
            case_name: report.case_name.clone(),
            pipeline: report.pipeline.clone(),
            tag: report.tag.clone(),
            model: report.model.clone(),
            elapsed_secs: report.elapsed_secs,
            hard_score: report.metrics.hard_score,
            metrics: report.metrics.clone(),
            judge: report.judge.clone(),
            report_rel_path: "demo/report.html".into(),
        };
        let lb_path =
            write_leaderboard_artifacts(tmp.path(), "20261213-120000", &[row]).expect("write lb");
        assert!(lb_path.exists());
        assert!(tmp.path().join("latest-leaderboard.html").exists());

        let lb_html = std::fs::read_to_string(&lb_path).expect("read leaderboard html");
        assert!(lb_html.starts_with("<!DOCTYPE html>"));
        assert!(lb_html.contains("Pen/1k"), "leaderboard should include Pen/1k column");
        assert!(lb_html.contains("C/M/m"), "leaderboard should include C/M/m column");
        assert!(lb_html.contains("vs 基线"), "leaderboard should include vs 基线 column");
        assert!(lb_html.contains("vs 人工"), "leaderboard should include vs 人工 column");
        assert!(lb_html.contains("标点"), "leaderboard should include 标点 diagnostic");
        assert!(lb_html.contains("照抄"), "leaderboard should include 照抄 diagnostic");
        assert!(lb_html.contains("复读"), "leaderboard should include 复读 diagnostic");
    }

    #[test]
    fn legacy_summary_json_without_new_fields_deserializes_and_renders_cleanly() {
        let legacy_json = r#"{
            "case_name": "shoshimin",
            "case_title": "旧版小市民",
            "tag": "legacy-v1",
            "pipeline": "bootstrap_qa",
            "generated_at": "2026-10-01 00:00:00",
            "mode": "from_db",
            "model": "old/model",
            "elapsed_secs": 3.2,
            "source_language": "Japanese",
            "metrics": {
                "total_sections": 2,
                "translated_sections": 2,
                "failed_sections": 0,
                "unbalanced_quote_sections": 1,
                "romaji_honorific_hits": 0,
                "kana_leak_hits": 1,
                "glossary_source_leak_hits": 0,
                "glossary_target_miss_hits": 0,
                "colloquial_hint_hits": 0,
                "avg_length_ratio": 1.0
            },
            "judge": {
                "judge_version": "mqm_lit_v1",
                "judge_provider": "old",
                "judge_model": "old-judge",
                "evaluated_units": 1,
                "total_source_chars": 500,
                "mqm_total": 96.0,
                "by_dimension": {
                    "accuracy": 96.0,
                    "voice": 100.0,
                    "style": 100.0,
                    "terminology": 100.0,
                    "format": 100.0
                },
                "critical_count": 0,
                "major_count": 0,
                "minor_count": 2
            },
            "glossary": [],
            "chapters": [{
                "chapter_idx": 0,
                "title": "Ch0",
                "status": "translated",
                "reference_title": null,
                "reference_full_text": null,
                "sections": [{
                    "section_idx": 0,
                    "section_id": "s0",
                    "status": "translated",
                    "source_text": "原文",
                    "translation_text": "译文",
                    "reference_slice": null,
                    "baseline_text": null,
                    "diagnostics": {
                        "length_ratio": 1.0,
                        "unbalanced_quotes": true,
                        "romaji_honorifics": [],
                        "kana_leaks": [],
                        "glossary_source_leaks": [],
                        "glossary_target_misses": [],
                        "colloquial_hints": []
                    }
                }]
            }],
            "compare_tag": null
        }"#;

        let legacy_report: BenchRunReport =
            serde_json::from_str(legacy_json).expect("legacy summary.json must deserialize");
        assert_eq!(legacy_report.metrics.total_source_chars, 0);
        assert_eq!(legacy_report.metrics.copy_suspect_sections, 0);
        assert_eq!(legacy_report.metrics.repeat_suspect_sections, 0);
        assert!(
            legacy_report
                .judge
                .as_ref()
                .expect("legacy judge")
                .pairwise_vs_ref
                .is_none()
        );

        let html = render_report_html(&legacy_report).expect("render legacy report html");
        assert!(html.starts_with("<!DOCTYPE html>"));

        let tmp = TempDir::new("elab_bench_legacy_lb");
        let row = LeaderboardRow {
            profile: "profiles/legacy.toml".into(),
            case_name: legacy_report.case_name,
            pipeline: legacy_report.pipeline,
            tag: legacy_report.tag,
            model: legacy_report.model,
            elapsed_secs: legacy_report.elapsed_secs,
            hard_score: legacy_report.metrics.hard_score,
            metrics: legacy_report.metrics,
            judge: legacy_report.judge,
            report_rel_path: "legacy/report.html".into(),
        };
        let lb_path =
            write_leaderboard_artifacts(tmp.path(), "20261213-120001", &[row]).expect("write legacy lb");
        assert!(lb_path.exists());
    }
}

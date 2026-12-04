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
    let html = format!(
        r##"<!DOCTYPE html>
<html lang="zh-CN">
<head>
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>Bench Leaderboard · {batch_ts}</title>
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
    .wrap {{ max-width: 1460px; margin: 0 auto; padding: 20px; }}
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
          <div class="meta">batch={batch_ts} · 按 MQM 总分（未开裁判时按硬规则分）降序排列</div>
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
            <th class="num">准确</th>
            <th class="num">语域</th>
            <th class="num">文风</th>
            <th class="num">专名</th>
            <th class="num">格式</th>
            <th class="num">硬规则分</th>
            <th class="num">盲测胜率</th>
            <th class="num">失败/引号/假名/漏词</th>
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
    const esc = s => (s || "").replace(/&/g,"&amp;").replace(/</g,"&lt;").replace(/>/g,"&gt;");
    const fmt = v => (v === null || v === undefined) ? "-" : v.toFixed(1);
    const cls = v => v >= 90 ? "ok" : (v >= 75 ? "warn" : "err");
    document.getElementById("rows").innerHTML = ROWS.map((r, i) => {{
      const j = r.judge;
      const pw = j && j.pairwise
        ? `${{j.pairwise.effective_win_rate.toFixed(0)}}% (${{j.pairwise.wins}}W/${{j.pairwise.ties}}T/${{j.pairwise.losses}}L)`
        : "-";
      return `<tr>
        <td class="num"><b>${{i + 1}}</b></td>
        <td><span class="tag">${{esc(r.pipeline)}}</span> <b>${{esc(r.tag)}}</b></td>
        <td>${{esc(r.case_name)}}</td>
        <td class="meta">${{esc(r.model)}}</td>
        <td class="num score ${{j ? cls(j.mqm_total) : ""}}">${{j ? fmt(j.mqm_total) : "未开裁判"}}</td>
        <td class="num">${{j ? fmt(j.by_dimension.accuracy) : "-"}}</td>
        <td class="num">${{j ? fmt(j.by_dimension.voice) : "-"}}</td>
        <td class="num">${{j ? fmt(j.by_dimension.style) : "-"}}</td>
        <td class="num">${{j ? fmt(j.by_dimension.terminology) : "-"}}</td>
        <td class="num">${{j ? fmt(j.by_dimension.format) : "-"}}</td>
        <td class="num score ${{cls(r.hard_score)}}">${{fmt(r.hard_score)}}</td>
        <td class="num">${{pw}}</td>
        <td class="num meta">${{r.metrics.failed_sections}}/${{r.metrics.unbalanced_quote_sections}}/${{r.metrics.kana_leak_hits}}/${{r.metrics.glossary_target_miss_hits}}</td>
        <td class="num meta">${{r.elapsed_secs.toFixed(1)}}s</td>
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
      return (s || "").replace(/&/g,"&amp;").replace(/</g,"&lt;").replace(/>/g,"&gt;");
    }}

    function scoreCls(v) {{ return v >= 90 ? "ok" : (v >= 75 ? "warn" : "err"); }}

    function renderBadges(d, status) {{
      const items = [];
      if (status === "failed") items.push(`<span class="badge err">FAILED</span>`);
      if (d.unbalanced_quotes) items.push(`<span class="badge err">引号未闭合</span>`);
      if (d.romaji_honorifics.length) items.push(`<span class="badge err">罗马音敬称: ${{esc(d.romaji_honorifics.join(", "))}}</span>`);
      if (d.kana_leaks.length) items.push(`<span class="badge err">假名残留: ${{esc(d.kana_leaks.join(", "))}}</span>`);
      if (d.glossary_source_leaks.length) items.push(`<span class="badge err">术语原文残留: ${{esc(d.glossary_source_leaks.join("; "))}}</span>`);
      if (d.glossary_target_misses.length) items.push(`<span class="badge warn">未用约定译名: ${{esc(d.glossary_target_misses.join("; "))}}</span>`);
      if (d.colloquial_hints.length) items.push(`<span class="badge warn">偏强口语: ${{esc(d.colloquial_hints.join(", "))}}</span>`);
      if (!items.length) items.push(`<span class="badge ok">硬规则通过 · 长度比 ${{d.length_ratio.toFixed(2)}}</span>`);
      else items.push(`<span class="badge">长度比 ${{d.length_ratio.toFixed(2)}}</span>`);
      return items.join("");
    }}

    function renderJudgeErrors(j) {{
      if (!j) return "";
      const pwHtml = j.pairwise
        ? `<div style="margin-bottom:6px;"><span class="badge ${{j.pairwise.winner==='candidate'?'ok':(j.pairwise.winner==='baseline'?'err':'warn')}}">盲测: ${{esc(j.pairwise.winner)}} (正:${{esc(j.pairwise.forward_pick)}} / 反:${{esc(j.pairwise.reverse_pick)}})</span> ${{esc(j.pairwise.rationale)}}</div>`
        : "";
      const errHtml = j.errors.length
        ? j.errors.map(e => `
            <div class="err-item">
              <span class="badge ${{e.severity==='critical'||e.severity==='major'?'err':'warn'}}">${{esc(e.severity)}} · ${{esc(e.dimension)}}</span>
              <b>${{esc(e.reason)}}</b>
              ${{e.candidate_quote ? `<div class="meta" style="margin-top:3px;">待测: 「${{esc(e.candidate_quote)}}」${{e.source_quote ? ` ｜ 原文/参照: 「${{esc(e.source_quote)}}」` : ""}}</div>` : ""}}
              ${{e.suggestion ? `<div style="color:var(--ok);margin-top:2px;">建议: ${{esc(e.suggestion)}}</div>` : ""}}
            </div>`).join("")
        : `<span class="badge ok">本段裁判无扣分项</span>`;
      return `<div class="judge-box">
        ${{pwHtml}}
        <div class="meta">MQM 得分: <b>${{j.mqm_score.toFixed(1)}}</b> (总扣分 -${{j.penalty_total.toFixed(1)}} / ${{j.source_chars}} 原文字) ${{j.brief_comment ? "· " + esc(j.brief_comment) : ""}}</div>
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
          <span class="pill ${{scoreCls(j.mqm_total)}}"><b>MQM 总分: ${{j.mqm_total.toFixed(1)}}</b> (${{esc(j.judge_model)}} · ${{esc(j.judge_version)}})</span>
          <span class="pill">准确: <b>${{j.by_dimension.accuracy.toFixed(1)}}</b></span>
          <span class="pill">语域: <b>${{j.by_dimension.voice.toFixed(1)}}</b></span>
          <span class="pill">文风: <b>${{j.by_dimension.style.toFixed(1)}}</b></span>
          <span class="pill">专名: <b>${{j.by_dimension.terminology.toFixed(1)}}</b></span>
          <span class="pill">格式: <b>${{j.by_dimension.format.toFixed(1)}}</b></span>
          <span class="pill">扣分统计: <b>${{j.critical_count}}C / ${{j.major_count}}M / ${{j.minor_count}}m</b> (${{j.evaluated_units}} 单元)</span>
          ${{j.pairwise ? `<span class="pill ok">盲测胜率 vs ${{esc(j.pairwise.baseline_tag)}}: <b>${{j.pairwise.effective_win_rate.toFixed(1)}}%</b> (${{j.pairwise.wins}}W/${{j.pairwise.ties}}T/${{j.pairwise.losses}}L)</span>` : ""}}
        </div>` : "";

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
            <span class="pill ${{scoreCls(m.hard_score)}}"><b>硬规则分: ${{m.hard_score.toFixed(1)}}</b></span>
            <span class="pill">Sections: <b>${{m.translated_sections}}/${{m.total_sections}}</b></span>
            <span class="pill ${{m.failed_sections ? "err" : "ok"}}">Failed: <b>${{m.failed_sections}}</b></span>
            <span class="pill ${{m.unbalanced_quote_sections ? "err" : "ok"}}">引号未闭合: <b>${{m.unbalanced_quote_sections}}</b></span>
            <span class="pill ${{m.romaji_honorific_hits ? "err" : "ok"}}">罗马音敬称: <b>${{m.romaji_honorific_hits}}</b></span>
            <span class="pill ${{m.kana_leak_hits ? "err" : "ok"}}">假名残留: <b>${{m.kana_leak_hits}}</b></span>
            <span class="pill ${{m.glossary_source_leak_hits ? "err" : "ok"}}">术语原词残留: <b>${{m.glossary_source_leak_hits}}</b></span>
            <span class="pill ${{m.glossary_target_miss_hits ? "warn" : "ok"}}">Glossary 未命中: <b>${{m.glossary_target_miss_hits}}</b></span>
            <span class="pill ${{m.colloquial_hint_hits ? "warn" : "ok"}}">偏强口语提示: <b>${{m.colloquial_hint_hits}}</b></span>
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
        title = report.case_title,
        tag = report.tag,
        data_json = data_json,
    ))
}

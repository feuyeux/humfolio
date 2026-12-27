#![forbid(unsafe_code)]

//! Stylesheet for the Humfolio offline Dioxus Desktop application.

pub const APP_CSS: &str = r#"
* { box-sizing: border-box; font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; }
body { margin: 0; background: #f4f6f9; color: #18222f; }
.shell { min-height: 100vh; display: flex; flex-direction: column; outline: none; }
.topbar { min-height: 64px; padding: 10px 20px; background: #fff; border-bottom: 1px solid #e2e8f0; display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 10px; }
.brand { font-size: 20px; font-weight: 800; color: #183b53; letter-spacing: -0.4px; display: flex; align-items: center; gap: 10px; }
.brand-logo { width: 32px; height: 32px; display: block; border-radius: 7px; flex-shrink: 0; }
.steps { display: flex; flex-wrap: wrap; gap: 6px; }
.step { border: 1px solid #cbd5e1; background: #fff; padding: 6px 12px; border-radius: 999px; cursor: pointer; font-weight: 600; font-size: 13px; }
.step.active { background: #183b53; color: #fff; border-color: #183b53; }
.toolbar-right { display: flex; align-items: center; gap: 8px; }
.badge { font-size: 12px; padding: 3px 10px; border-radius: 999px; background: #d5eee8; color: #123f38; font-weight: 600; }
.kbd-hint { font-size: 11px; color: #475569; background: #f1f5f9; border: 1px solid #e2e8f0; border-radius: 6px; padding: 3px 8px; }
.content { padding: 18px 22px; max-width: 1180px; width: 100%; margin: 0 auto; }
.meta-bar { margin-bottom: 10px; }
.card { background: #fff; border: 1px solid #e2e8f0; border-radius: 14px; padding: 18px; }
.row-between { display: flex; justify-content: space-between; align-items: center; flex-wrap: wrap; gap: 8px; }
.muted { color: #64748b; font-size: 13px; }
.status { background: #eef6ff; color: #1e3a8a; padding: 8px 12px; border-radius: 8px; font-size: 13px; margin-bottom: 12px; }
.warn-bar { background: #fef2f2; color: #991b1b; border: 1px solid #fecaca; padding: 8px 12px; border-radius: 8px; font-size: 13px; margin: 10px 0; }
.controls { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; margin: 12px 0; }
button, select, input { padding: 7px 12px; border-radius: 8px; border: 1px solid #cbd5e1; background: #fff; font-weight: 600; font-size: 13px; }
button { cursor: pointer; }
button:disabled { opacity: 0.45; cursor: not-allowed; }
button.primary { background: #247265; color: #fff; border-color: #247265; }
button.danger { background: #b91c1c; color: #fff; border-color: #b91c1c; }
button.fav { background: #fef3c7; border-color: #f59e0b; color: #92400e; }
.score-canvas { overflow-x: auto; border: 1px solid #e2e8f0; border-radius: 10px; padding: 10px; background: #f8fafc; margin: 10px 0; }
.wave-strip { position: relative; display: flex; align-items: center; gap: 2px; height: 68px; background: #f1f5f9; border-radius: 8px; padding: 6px; overflow: hidden; cursor: crosshair; }
.wave-sel { position: absolute; top: 0; bottom: 0; background: rgba(36, 114, 101, 0.16); border-left: 2px solid #247265; border-right: 2px solid #247265; pointer-events: none; }
.wave-playhead { position: absolute; top: 0; bottom: 0; width: 2px; background: #183b53; pointer-events: none; z-index: 2; }
.wave-bar { flex: 1; background: #247265; border-radius: 2px; min-width: 2px; }
.score-interactive { cursor: pointer; }
.progress-bar { width: 100%; height: 10px; background: #e2e8f0; border-radius: 999px; overflow: hidden; margin: 12px 0; }
.progress-fill { height: 100%; background: #247265; transition: width 80ms linear; }
.rms-meter { width: 160px; height: 14px; background: #e2e8f0; border-radius: 999px; overflow: hidden; border: 1px solid #cbd5e1; }
.rms-fill { height: 100%; background: linear-gradient(90deg, #247265, #e6c48a, #b91c1c); transition: width 70ms linear; }
.rec-banner { display: flex; flex-direction: column; gap: 8px; padding: 12px 14px; border-radius: 10px; margin: 10px 0; font-size: 13px; border: 1px solid #e2e8f0; background: #f8fafc; }
.rec-banner.live { background: #fef2f2; border-color: #f87171; color: #7f1d1d; }
.rec-banner.ok { background: #ecfdf5; border-color: #6ee7b7; color: #065f46; }
.rec-banner.warn { background: #fffbeb; border-color: #fcd34d; color: #92400e; }
.rec-banner.err { background: #fef2f2; border-color: #fca5a5; color: #991b1b; }
.rec-dot { width: 10px; height: 10px; border-radius: 50%; background: #dc2626; display: inline-block; animation: rec-pulse 1s ease-in-out infinite; flex-shrink: 0; }
@keyframes rec-pulse { 0%, 100% { opacity: 1; transform: scale(1); } 50% { opacity: 0.35; transform: scale(0.82); } }
.rec-row { display: flex; align-items: center; flex-wrap: wrap; gap: 10px; }
.rec-timer { font-variant-numeric: tabular-nums; font-weight: 700; font-size: 15px; }
.rec-actions { display: flex; align-items: center; flex-wrap: wrap; gap: 8px; }
.rec-min-bar { flex: 1; min-width: 120px; height: 6px; border-radius: 999px; background: rgba(127, 29, 29, 0.15); overflow: hidden; }
.rec-min-fill { height: 100%; background: #247265; transition: width 80ms linear; }
.wave-label { display: flex; justify-content: space-between; align-items: center; font-size: 12px; color: #475569; margin: 10px 0 4px; }
.wave-empty { width: 100%; text-align: center; color: #64748b; font-size: 12px; }
.wave-bar.live { background: #dc2626; }
.doubt-bar { background: #fffbeb; border: 1px solid #fcd34d; padding: 8px 10px; border-radius: 8px; display: flex; flex-wrap: wrap; gap: 6px; align-items: center; margin-bottom: 8px; font-size: 13px; }
.melody-hero { display: flex; justify-content: space-between; align-items: center; flex-wrap: wrap; gap: 10px; padding: 12px 14px; border-radius: 10px; background: linear-gradient(90deg, #eef6ff, #ecfdf5); border: 1px solid #cbd5e1; margin-bottom: 10px; }
.melody-hero-title { font-size: 15px; font-weight: 700; color: #183b53; }
.melody-hero-meta { font-size: 12px; color: #475569; margin-top: 2px; }
.note-chips { display: flex; flex-wrap: wrap; gap: 6px; margin: 8px 0; max-height: 112px; overflow-y: auto; padding: 4px; background: #f8fafc; border: 1px solid #e2e8f0; border-radius: 8px; }
.chord-grid { display: flex; flex-wrap: wrap; gap: 6px; margin: 10px 0; }
.chip, .chord-cell { font-size: 12px; padding: 5px 9px; }
.chip.active, .chord-cell.active { background: #6d28d9; color: #fff; border-color: #6d28d9; }
.chip.multi { background: #dbeafe; border-color: #3b82f6; }
.mixer-panel { background: #f8fafc; border: 1px solid #e2e8f0; border-radius: 10px; padding: 12px; margin: 12px 0; }
.mixer-row { display: flex; align-items: center; justify-content: space-between; flex-wrap: wrap; gap: 8px; padding: 6px 0; border-bottom: 1px solid #e2e8f0; }
.mixer-row:last-child { border-bottom: none; }
.section-box { background: #f8fafc; border: 1px solid #e2e8f0; border-radius: 10px; padding: 10px 12px; margin: 10px 0; }
.section-title { font-size: 12px; font-weight: 700; color: #183b53; margin-bottom: 4px; }
.info-note { background: #eef6ff; border: 1px solid #bfdbfe; color: #1e3a8a; border-radius: 8px; padding: 8px 12px; font-size: 12px; margin: 8px 0; }
.sf2-bar { display: flex; justify-content: space-between; align-items: center; flex-wrap: wrap; gap: 8px; background: #f8fafc; border: 1px dashed #cbd5e1; border-radius: 8px; padding: 8px 12px; margin: 10px 0; }
.modal-backdrop { position: fixed; top: 0; right: 0; bottom: 0; left: 0; z-index: 1000; background: rgba(15,23,42,0.45); display: flex; align-items: center; justify-content: center; padding: 16px; }
.modal { background: #fff; border-radius: 14px; padding: 20px; max-width: 560px; width: 100%; max-height: 80vh; overflow-y: auto; }
.lib-row { padding: 8px 0; border-bottom: 1px solid #e2e8f0; }
.diag-pre { background: #0f172a; color: #e2e8f0; padding: 12px; border-radius: 8px; font-size: 12px; overflow-x: auto; }
"#;

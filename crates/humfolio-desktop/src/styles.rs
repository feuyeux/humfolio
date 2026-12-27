#![forbid(unsafe_code)]

//! Stylesheet for the Humfolio offline Dioxus Desktop application.

pub const APP_CSS: &str = r#"
* { box-sizing: border-box; font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; }
body { margin: 0; background: #f4f6f9; color: #18222f; }
.shell { min-height: 100vh; display: flex; flex-direction: column; outline: none; }
.topbar { min-height: 64px; padding: 10px 20px; background: #fff; border-bottom: 1px solid #e2e8f0; display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 10px; }
.brand { font-size: 20px; font-weight: 800; color: #183b53; letter-spacing: -0.4px; display: flex; align-items: center; gap: 8px; }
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
.wave-strip { display: flex; align-items: center; gap: 2px; height: 64px; background: #f1f5f9; border-radius: 8px; padding: 6px; overflow: hidden; }
.wave-bar { flex: 1; background: #247265; border-radius: 2px; min-width: 2px; }
.rms-meter { width: 140px; height: 12px; background: #e2e8f0; border-radius: 999px; overflow: hidden; }
.rms-fill { height: 100%; background: linear-gradient(90deg, #247265, #e6c48a); transition: width 60ms linear; }
.doubt-bar { background: #fffbeb; border: 1px solid #fcd34d; padding: 8px 10px; border-radius: 8px; display: flex; flex-wrap: wrap; gap: 6px; align-items: center; margin-bottom: 8px; }
.note-chips, .chord-grid { display: flex; flex-wrap: wrap; gap: 6px; margin: 10px 0; }
.chip, .chord-cell { font-size: 12px; padding: 5px 9px; }
.chip.active, .chord-cell.active { background: #6d28d9; color: #fff; border-color: #6d28d9; }
.chip.multi { background: #dbeafe; border-color: #3b82f6; }
.mixer-panel { background: #f8fafc; border: 1px solid #e2e8f0; border-radius: 10px; padding: 12px; margin: 12px 0; }
.mixer-row { display: flex; align-items: center; justify-content: space-between; flex-wrap: wrap; gap: 8px; padding: 6px 0; border-bottom: 1px solid #e2e8f0; }
.mixer-row:last-child { border-bottom: none; }
.modal-backdrop { position: fixed; inset: 0; background: rgba(15,23,42,0.45); display: flex; align-items: center; justify-content: center; padding: 16px; }
.modal { background: #fff; border-radius: 14px; padding: 20px; max-width: 560px; width: 100%; max-height: 80vh; overflow-y: auto; }
.lib-row { padding: 8px 0; border-bottom: 1px solid #e2e8f0; }
.diag-pre { background: #0f172a; color: #e2e8f0; padding: 12px; border-radius: 8px; font-size: 12px; overflow-x: auto; }
"#;

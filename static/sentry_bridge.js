// Forwards wasm panics and IPC/command failures to Sentry when the
// tauri-plugin-sentry global (window.Sentry) is present. Every function is a
// no-op outside the packaged app (plain browser / dev), where window.Sentry is
// absent, and never throws.

// How long to keep polling for the injected Sentry client before giving up
// (the plugin injects it at webview init, usually before this runs).
var WASM_ATTACH_MAX_TRIES = 50;
var WASM_ATTACH_INTERVAL_MS = 100;

// Wire the vendored @sentry/wasm integration so wasm stack frames symbolicate to
// Rust function + file:line (server-side, against the uploaded debug file, keyed
// by the build_id baked into the wasm). Patch WebAssembly synchronously NOW —
// this script runs before the deferred wasm module below it — so the module is
// registered as a debug image the moment it instantiates. Then attach the
// integration to the plugin-injected client (for the processEvent that rewrites
// frames + adds debug_meta) as soon as that client exists.
(function() {
    var sw = window.__SentryWasm;
    if (!sw) {
        return;
    }
    try {
        sw.patchWebAssembly();
    } catch (e) {}
    var tries = 0;
    function attach() {
        try {
            var client = window.Sentry && window.Sentry.getClient && window.Sentry.getClient();
            if (client) {
                client.addIntegration(sw.wasmIntegration());
                return;
            }
        } catch (e) {
            return;
        }
        if (tries++ < WASM_ATTACH_MAX_TRIES) {
            setTimeout(attach, WASM_ATTACH_INTERVAL_MS);
        }
    }
    attach();
})();

window.__turnout_report_panic = function(msg) {
    try {
        if (window.Sentry && window.Sentry.captureException) {
            window.Sentry.captureException(new Error(msg));
        }
    } catch (e) {}
};

window.__turnout_report_error = function(context, detail) {
    try {
        if (window.Sentry && window.Sentry.captureMessage) {
            window.Sentry.captureMessage(context + ": " + detail, "error");
        }
    } catch (e) {}
};

// Record a breadcrumb — a step in the trail Sentry attaches to the next error,
// so a report reads as "what the user did" rather than a bare stack. Level is
// "info" for actions and "warning" for non-fatal failures.
window.__turnout_breadcrumb = function(category, message, level) {
    try {
        if (window.Sentry && window.Sentry.addBreadcrumb) {
            window.Sentry.addBreadcrumb({
                category: category,
                message: message,
                level: level || "info",
            });
        }
    } catch (e) {}
};

// "Report a Problem": Sentry's feedback form, opened from the app menu, which
// sends the main window the event below. The report carries a picture of the map
// and Turnout's recent log, and the form tells the user so.
var PROBLEM_REPORT_EVENT = "open-problem-report";
// The map picture's longest side, so a large window doesn't send megabytes.
var REPORT_IMAGE_MAX_SIDE = 1600;
var REPORT_IMAGE_QUALITY = 0.85;
var _problemReport = null;

function problemReportIntegration() {
    if (_problemReport) {
        return _problemReport;
    }
    var S = window.Sentry;
    var client = S && S.getClient && S.getClient();
    if (!client || !S.feedbackIntegration) {
        return null;
    }
    _problemReport = S.feedbackIntegration({
        autoInject: false,
        showBranding: false,
        colorScheme: "system",
        enableScreenshot: false,
        showName: false,
        formTitle: "Report a Problem",
        messageLabel: "What went wrong?",
        messagePlaceholder: "What were you doing, and what did you expect? A picture of the map and Turnout's recent log are sent with your report.",
        emailLabel: "Email (optional, if you'd like a reply)",
        submitButtonLabel: "Send Report",
        successMessageText: "Thanks, your report was sent.",
        onFormClose: clearReportAttachments,
        onSubmitSuccess: clearReportAttachments,
        onSubmitError: clearReportAttachments,
    });
    client.addIntegration(_problemReport);
    return _problemReport;
}

function clearReportAttachments() {
    try {
        window.Sentry.getCurrentScope().clearAttachments();
    } catch (e) {}
}

// The map as a JPEG, scaled down to REPORT_IMAGE_MAX_SIDE, or null.
function mapPicture() {
    if (!window.map_snapshot_canvas) {
        return Promise.resolve(null);
    }
    return window.map_snapshot_canvas().then(function(canvas) {
        if (!canvas) {
            return null;
        }
        var scale = Math.min(1, REPORT_IMAGE_MAX_SIDE / Math.max(canvas.width, canvas.height));
        var out = document.createElement("canvas");
        out.width = Math.round(canvas.width * scale);
        out.height = Math.round(canvas.height * scale);
        out.getContext("2d").drawImage(canvas, 0, 0, out.width, out.height);
        return new Promise(function(resolve) {
            out.toBlob(function(blob) {
                if (!blob) {
                    resolve(null);
                    return;
                }
                blob.arrayBuffer().then(function(buf) { resolve(new Uint8Array(buf)); }, function() { resolve(null); });
            }, "image/jpeg", REPORT_IMAGE_QUALITY);
        });
    }, function() { return null; });
}

function recentLog() {
    var tauri = window.__TAURI__;
    if (!tauri || !tauri.core) {
        return Promise.resolve(null);
    }
    return tauri.core.invoke("recent_log").then(null, function() { return null; });
}

window.__turnout_open_problem_report = function() {
    var feedback = problemReportIntegration();
    if (!feedback) {
        return;
    }
    Promise.all([mapPicture(), recentLog()]).then(function(parts) {
        var scope = window.Sentry.getCurrentScope();
        scope.clearAttachments();
        if (parts[0]) {
            scope.addAttachment({ filename: "map.jpg", data: parts[0], contentType: "image/jpeg" });
        }
        if (parts[1]) {
            scope.addAttachment({ filename: "log-tail.txt", data: parts[1], contentType: "text/plain" });
        }
        return feedback.createForm();
    }).then(function(form) {
        form.appendToDom();
        form.open();
    }).catch(function(e) {
        clearReportAttachments();
        if (window.Sentry && window.Sentry.captureException) {
            window.Sentry.captureException(e);
        }
    });
};

(function() {
    var tauri = window.__TAURI__;
    if (tauri && tauri.event && tauri.event.listen) {
        tauri.event.listen(PROBLEM_REPORT_EVENT, function() {
            window.__turnout_open_problem_report();
        });
    }
})();

// Admin Console. Every page works without this script.
(() => {
    "use strict";

    // Light or dark, as chosen here or on the test page; otherwise the system decides. This runs
    // in the head, so the page is never painted in the other colours first.
    const root = document.documentElement;
    try {
        const chosen = localStorage.getItem("tp-theme");
        if (chosen === "dark" || chosen === "light") {
            root.dataset.theme = chosen;
        }
    } catch {
        // Storage is closed: the system decides.
    }

    function themeButton() {
        const button = document.getElementById("theme");
        if (!button) {
            return;
        }
        button.hidden = false;
        button.addEventListener("click", () => {
            const system = matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
            const next = (root.dataset.theme ?? system) === "dark" ? "light" : "dark";
            root.dataset.theme = next;
            try {
                localStorage.setItem("tp-theme", next);
            } catch {
                // For this page only.
            }
        });
    }

    // The sign-in key comes in the URL fragment: put it in its field, then drop it from the
    // address bar and the history.
    function signInKey() {
        const key = document.getElementById("key");
        if (key && location.hash.length > 1) {
            key.value = location.hash.slice(1);
            history.replaceState(null, "", location.pathname);
            const code = document.getElementById("code");
            if (code) {
                code.focus();
            }
        }
    }

    // A running job: ask whether anything changed, and load the page again when it did.
    function followJob() {
        const job = document.querySelector("[data-job-state]");
        if (!job) {
            return;
        }
        const timer = setInterval(async () => {
            const answer = await fetch(job.dataset.jobState).catch(() => null);
            if (!answer) {
                return;
            }
            // Signed out or gone: the page itself says which.
            const state = answer.ok ? await answer.json().catch(() => null) : null;
            if (!state || !state.open || state.version !== job.dataset.version) {
                clearInterval(timer);
                location.replace(job.dataset.jobPage);
            }
        }, 2000);
    }

    // A form is sent once.
    function sendOnce() {
        for (const form of document.forms) {
            form.addEventListener("submit", () => {
                for (const button of form.querySelectorAll("button")) {
                    button.disabled = true;
                }
            });
        }
    }

    document.addEventListener("DOMContentLoaded", () => {
        themeButton();
        signInKey();
        followJob();
        sendOnce();
    });
})();

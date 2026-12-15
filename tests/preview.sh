#!/usr/bin/env bash
# Unit-test the actual Go HTTP wrapper without building ARTEX or starting a server.
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
awk '/^cat >cmd\/artex\/preview.go /{take=1; next} /^GO$/{exit} take' "$here/host/panel-build" >"$tmp/preview.go"
cd "$tmp"
cat >preview_test.go <<'GO'
package main

import (
    "net/http"
    "net/http/httptest"
    "testing"
)

func TestVerificationOnly(t *testing.T) {
    t.Setenv("CLOUD_ID", "verification-1")
    handler := preview(http.HandlerFunc(func(w http.ResponseWriter,r *http.Request){
        w.WriteHeader(http.StatusOK)
    }))
    for _, c := range []struct{ method, path string; upgrade bool; allowed bool }{
        {"GET", "/", false, true},
        {"GET", "/api/ready", false, true},
        {"POST", "/api/auth/init", false, true},
        {"POST", "/api/auth/login", false, true},
        {"POST", "/api/llm/test", false, true},
        {"POST", "/api/llm/models", false, true},
        {"POST", "/api/tasks", false, false},
        {"POST", "/api/llm", false, false},
        {"PATCH", "/api/settings", false, false},
        {"DELETE", "/api/tasks/1", false, false},
        {"GET", "/api/socket", true, false},
    } {
        req := httptest.NewRequest(c.method, c.path, nil)
        if c.upgrade { req.Header.Set("Upgrade","websocket") }
        w := httptest.NewRecorder()
        handler.ServeHTTP(w,req)
        expected := http.StatusForbidden
        if c.allowed { expected = http.StatusOK }
        if w.Code != expected || w.Header().Get("X-Artex-Cloud")!="verification-1" {
            t.Errorf("%s %s returned %d (want %d) or wrong instance identity",c.method,c.path,w.Code,expected)
        }
    }
}
GO
go test preview.go preview_test.go

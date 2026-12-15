#!/usr/bin/env bash
# Generate the LiteLLM configuration and restrict the guest key to its model.
custom_auth() {
  cat <<'PY'
# Two keys without a database. LITELLM_MASTER_KEY is the gateway's own admin key and never
# leaves the host. GUEST_KEY may list models and ask for a chat completion from
# GUEST_MODELS, and nothing else: every other route is refused here, before LiteLLM looks.
# The host supplies both keys through the environment.
import hmac, os
from fastapi import Request
from litellm.proxy._types import UserAPIKeyAuth, LitellmUserRoles, ProxyException

GUEST_ROUTES = {"/v1/models", "/models", "/v1/chat/completions", "/chat/completions"}

def _deny(message: str, code: int):
    raise ProxyException(message=message, type="auth_error", param="api_key", code=code)

async def user_api_key_auth(request: Request, api_key: str) -> UserAPIKeyAuth:
    key = (api_key or "").encode()
    if hmac.compare_digest(key, os.environ["LITELLM_MASTER_KEY"].encode()):
        return UserAPIKeyAuth(api_key=api_key, user_role=LitellmUserRoles.PROXY_ADMIN)
    if hmac.compare_digest(key, os.environ["GUEST_KEY"].encode()):
        if request.url.path not in GUEST_ROUTES:
            _deny("this key may not use " + request.url.path, 403)
        return UserAPIKeyAuth(api_key=api_key, user_role=LitellmUserRoles.INTERNAL_USER,
                              models=os.environ["GUEST_MODELS"].split(","))
    _deny("invalid key", 401)
PY
}

config() {
  local model="$1" context="$2" mock="$3"
  printf 'model_list:\n  - model_name: %s\n    litellm_params:\n' "$model"
  if [[ -n "$mock" ]]; then
    printf '      model: openai/mock\n      api_base: http://127.0.0.1:9/v1\n      api_key: none\n      mock_response: "ok"\n'
  else
    printf '      model: openai/%s\n      api_base: os.environ/UPSTREAM_URL\n      api_key: os.environ/UPSTREAM_KEY\n' "$model"
  fi
  printf '    model_info:\n      max_input_tokens: %s\n' "$context"
  printf 'litellm_settings:\n  drop_params: true\n  enable_post_custom_auth_checks: true\n'
  printf 'general_settings:\n  custom_auth: custom_auth.user_api_key_auth\n  custom_auth_run_common_checks: true\n'
}


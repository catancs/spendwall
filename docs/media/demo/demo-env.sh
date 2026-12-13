# Sourced (hidden) by demo.tape. Builds a throwaway HOME so the recording never
# touches a real ~/.spendwall, starts the fake upstream, and points Spendwall's
# Anthropic/OpenAI upstreams at it. No real API key or provider is involved.
#
#   REPO=/path/to/spendwall DEMO_HOME=/tmp/sw-demo vhs docs/media/demo/demo.tape
set -e
: "${REPO:?set REPO}" "${DEMO_HOME:?set DEMO_HOME}"
rm -rf "$DEMO_HOME" && mkdir -p "$DEMO_HOME"
export HOME="$DEMO_HOME"
export PATH="$REPO/target/release:$PATH"
cd "$HOME"
( python3 "$REPO/docs/media/demo/mock_upstream.py" 9911 >/dev/null 2>&1 & )
spendwall init >/dev/null
sed -i.bak 's#https://api.anthropic.com#http://127.0.0.1:9911#g; s#https://api.openai.com#http://127.0.0.1:9911#g' "$HOME/.spendwall/config.toml"
set +e

# `ask` is a stand-in agent: one Anthropic Messages call through the proxy,
# tagged with a Spendwall-Agent header, printed as a one-liner.
ask() {
  local out code
  out=$(curl -s -w '\n%{http_code}' "$ANTHROPIC_BASE_URL/v1/messages" \
    -H 'content-type: application/json' -H 'anthropic-version: 2023-06-01' \
    -H 'x-api-key: demo-not-a-real-key' -H 'spendwall-agent: refactor-bot' \
    -d "{\"model\":\"claude-opus-4-1\",\"max_tokens\":1024,\"messages\":[{\"role\":\"user\",\"content\":\"$1\"}]}")
  code=${out##*$'\n'}; out=${out%$'\n'*}
  if [ "$code" = 200 ]; then
    printf '\033[32mHTTP %s\033[0m  %s\n' "$code" "$(echo "$out" | jq -r '"\(.model): \(.content[0].text)  (\(.usage.input_tokens) in / \(.usage.output_tokens) out)"')"
  else
    printf '\033[31mHTTP %s\033[0m  %s\n' "$code" "$(echo "$out" | jq -r '.error.type + ": " + .error.message')"
  fi
}
export PS1=$'\[\033[38;5;245m\]~ \[\033[38;5;111m\]$\[\033[0m\] '

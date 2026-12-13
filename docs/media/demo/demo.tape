# Spendwall terminal demo. Render from the repo root after `cargo build --release`:
#   REPO=$PWD DEMO_HOME=/tmp/demo vhs docs/media/demo/demo.tape
Output docs/media/demo/demo.mp4

Set Shell bash
Set FontFamily "JetBrains Mono"
Set FontSize 17
Set Width 1280
Set Height 800
Set Padding 28
Set Margin 24
Set MarginFill "#1b1d2b"
Set WindowBar Colorful
Set BorderRadius 10
Set LineHeight 1.25
Set Theme "Catppuccin Mocha"
Set TypingSpeed 35ms
Set CursorBlink false

Hide
Type "source $REPO/docs/media/demo/demo-env.sh && clear"
Enter
Sleep 1.5s
Show

Type "# start the local daemon: panel :4747, proxy :4748"
Enter
Type "spendwall start"
Enter
Sleep 1.5s

Type "# a 5 cent daily budget for anything that talks to Anthropic"
Enter
Type "spendwall caps add --id agent-daily --period 1d --limit-cents 5 --action block --provider anthropic"
Enter
Sleep 1.5s

Type "# point the agent at the proxy instead of api.anthropic.com"
Enter
Type "export ANTHROPIC_BASE_URL=http://127.0.0.1:4748"
Enter
Sleep 500ms

Type "ask 'Plan the refactor'"
Enter
Sleep 1.5s
Type "ask 'Now do the whole repo'"
Enter
Sleep 2.5s

Type "# every request, allowed or blocked, lands in the local ledger"
Enter
Type "spendwall ls --by agent"
Enter
Sleep 2s
Type "sqlite3 -box ~/.spendwall/spendwall.db 'select agent_id, model, decision, outcome from spend_events'"
Enter
Sleep 5s

Hide
Type "spendwall stop >/dev/null; pkill -f mock_upstream.py; clear"
Enter
Show

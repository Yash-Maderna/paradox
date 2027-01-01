export GIT_CONFIG_NOSYSTEM=1 PYTHONIOENCODING=utf-8 PYTHONUTF8=1
export KILLS=150
here="$PWD/tries"
py=python3; [ "$RUNNER_OS" = Windows ] && py=python
$py -m venv "$RUNNER_TEMP/v" && { [ "$RUNNER_OS" = Windows ] && py="$RUNNER_TEMP/v/Scripts/python" || py="$RUNNER_TEMP/v/bin/python"; }
"$py" -m pip -q install zstandard blake3 2>&1 | tail -2
git --version; uname -a
for f in ${TRIES:-fourth}; do "$py" "$here/$f.py"; done
[ "$RUNNER_OS" = Linux ] && FLAT=1 "$py" "$here/hard.py" power_loss
true

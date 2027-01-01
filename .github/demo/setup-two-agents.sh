#!/bin/sh
# Builds a throwaway repository for the two-agents demo: a bare remote, one real check (no two services share
# a port), and bay installed in a private HOME.
# Usage: setup-two-agents.sh <empty-dir>. Needs bay, git and python3 on PATH.
set -eu
R=$(cd "$(dirname "$0")" && pwd)
D=$1; mkdir -p "$D/home/.local/bin"
export HOME="$D/home"; unset CLAUDE_CONFIG_DIR; export PATH="$HOME/.local/bin:$PATH"
cp "$(command -v bay)" "$HOME/.local/bin/"
git config --global user.name "Ada"; git config --global user.email ada@example.com; git config --global init.defaultBranch main
cd "$D"; git init -q --bare remote.git; git clone -q remote.git app 2>/dev/null; cd app
mkdir -p .bay services scripts
: > .bay/config.toml
cp "$R/../../examples/first-check/check.py" .bay/check.py
cat > .bay/policy.toml <<'EOF'
revision = 1

[[check]]
id = "ports"
environment = "local"
command = ".bay/check.py sh scripts/ports.sh"
adapter = [".bay/check.py"]
expected_minimum = 1
path = ["/usr/local/bin", "/usr/bin", "/bin"]
EOF
cat > scripts/ports.sh <<'EOF'
# One test: no two services listen on the same port.
for port in $(sed -n 's/^port *= *//p' services/*.conf | sort | uniq -d); do
  echo "port $port is used twice:" $(grep -l "^port *= *$port\$" services/*.conf)
  exit 1
done
EOF
echo "port = 443" > services/gateway.conf
git add -A; git commit -qm "start"; git push -q origin main 2>/dev/null
"$HOME/.local/bin/bay" install --main main --remote origin --json >/dev/null 2>&1

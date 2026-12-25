#!/usr/bin/env bash
# Builds for the Pi and installs there. Usage: scripts/deploy.sh [host]
# A shot in progress is stopped, so deploy between jobs.
set -euo pipefail
cd "$(dirname "$0")/.."
host="${1:-omni-pi.local}"
target=aarch64-unknown-linux-gnu

(cd frontend && trunk build --release)
cargo build --release --locked -p backend --target "$target"

stage="$(ssh "$host" mktemp -d)"
scp -q "target/$target/release/backend" deploy/starpress.service designs/*.svg "$host:$stage/"
ssh "$host" "set -e
  sudo install -D -m 755 $stage/backend /opt/starpress/starpress.new
  sudo mv /opt/starpress/starpress.new /opt/starpress/starpress
  sudo install -m 644 $stage/starpress.service /etc/systemd/system/starpress.service
  sudo install -d -m 700 /var/lib/starpress /var/lib/starpress/designs
  # Designs on the Pi are never overwritten, a job in progress may depend on them.
  sudo cp --update=none $stage/*.svg /var/lib/starpress/designs/
  rm -r $stage
  # The old preview holds the camera.
  systemctl --user stop omni-view 2>/dev/null || true
  sudo systemctl daemon-reload
  sudo systemctl enable --quiet starpress
  sudo systemctl restart starpress
  # Long enough for the camera and the laser to come up, or for a crash to show.
  sleep 8
  systemctl is-active starpress
  test \"\$(systemctl show starpress -p NRestarts --value)\" = 0
  port=\"\$(systemctl show starpress -p Environment --value | grep -oE 'PORT=[0-9]+' | tail -n1 | cut -d= -f2)\"
  curl -fsS \"localhost:\${port:-3000}/api/health\""
echo
echo "ssh -L 3000:localhost:3000 $host, then http://localhost:3000"

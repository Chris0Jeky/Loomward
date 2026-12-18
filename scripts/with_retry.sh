# Sourced by the nightly workflow: `with_retry ATTEMPTS DELAY COMMAND...` runs COMMAND until it succeeds,
# at most ATTEMPTS times, sleeping DELAY * attempt seconds between tries. Each failure is a visible
# GitHub warning; the last one is the command's own status. Retry a whole delete-then-create step, not
# one call, so a partly created release is deleted again before the next create.
with_retry() {
  local attempts=$1 delay=$2 attempt=1 status
  shift 2
  while true; do
    "$@" && return 0
    status=$?
    if [ "$attempt" -ge "$attempts" ]; then
      echo "::error::$1 failed $attempt time(s), last status $status"
      return "$status"
    fi
    echo "::warning::$1 failed (status $status, attempt $attempt of $attempts); retrying in $((delay * attempt)) s"
    sleep "$((delay * attempt))"
    attempt=$((attempt + 1))
  done
}

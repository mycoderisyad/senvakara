#!/bin/sh
# Stand-in for an older senvakara-agent left on a host (tools/module-test case
# monitoring.agent): it only answers `version`; anything else sleeps.
case ${1:-} in
  version) echo "senvakara-agent 0.0.1, protocol 1..=1" ;;
  *) exec sleep 2147483647 ;;
esac

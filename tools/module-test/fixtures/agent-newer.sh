#!/bin/sh
# Stand-in for a newer senvakara-agent than the one under test (tools/module-test
# case monitoring.agent): it only answers `version`; anything else sleeps.
case ${1:-} in
  version) echo "senvakara-agent 999.0.0, protocol 1..=1" ;;
  *) exec sleep 2147483647 ;;
esac

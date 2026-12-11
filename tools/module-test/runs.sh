# Sourced by run.sh: what a case adds in examples/module_case/runs.rs (files
# uploaded with the module, settings filled in from them, further runs). Uses
# run.sh's globals and helpers (WORK, LOG, SYS_DIR, as_root, run_script, ...).
# shellcheck shell=bash disable=SC2153,SC2034

# Uploads of a case (runs.rs): each copied into $WORK as upload-<name>, and a
# sed script that writes their SHA-256 and `version` where a setting says
# @sha256:<name> or @version:<name>, as the app fills in the agent's.
# Returns 1 with SKIP_WHY set when an env: upload is not there.
SUBST=
SKIP_WHY=
prepare_uploads() {
  local u name src file var ver
  SUBST=
  : >"$WORK/subst.sed"
  for u in $UPLOADS; do
    name=${u%%=*} src=${u#*=}
    case $src in
      env:*)
        var=${src#env:}
        file=${!var:-}
        if [ -z "$file" ] || [ ! -f "$file" ]; then
          SKIP_WHY="$var does not name a file (the $name to upload)"
          return 1
        fi ;;
      *) file=$here/fixtures/${src#fixture:} ;;
    esac
    cp "$file" "$WORK/upload-$name" && chmod 0755 "$WORK/upload-$name" || return 1
    printf 's/@sha256:%s/%s/g\n' "$name" "$(sha256sum <"$WORK/upload-$name" | cut -d ' ' -f 1)" >>"$WORK/subst.sed"
    ver=$({ "$WORK/upload-$name" version 2>/dev/null || true; } | awk 'NR == 1 { sub(/,$/, "", $2); print $2 }')
    [[ $ver =~ ^[0-9A-Za-z.+-]+$ ]] && printf 's/@version:%s/%s/g\n' "$name" "$ver" >>"$WORK/subst.sed"
    SUBST=1
  done
  return 0
}

# The file to send for a script or health batch: with the upload values filled in.
filled() { # local-file
  if [ -z "$SUBST" ]; then printf '%s' "$1"; return; fi
  local out
  out=$WORK/filled-$(basename "$(dirname "$1")")-$(basename "$1")
  sed -f "$WORK/subst.sed" "$1" >"$out"
  printf '%s' "$out"
}

# A case's further runs at one point of the sequence (runs.rs): files placed as
# root, check (and apply, and check again) with the run's settings, and with
# `unchanged` the same snapshot comparison as the idempotence step.
extra_runs() { # before|after_health
  local name spec_var rep_var when check apply recheck unchanged r p
  for name in $XRUNS; do
    spec_var=XRUN_$name
    rep_var=XREPLACE_$name
    read -r when check apply recheck unchanged <<<"${!spec_var}"
    [ "$when" = "$1" ] || continue
    log "=== run $name"
    for r in ${!rep_var}; do
      p=${r%%=*}
      as_root "cat >$(sq "$p.svtest") && chmod 0755 $(sq "$p.svtest") && mv -f $(sq "$p.svtest") $(sq "$p")" \
        <"$here/fixtures/${r#*=fixture:}" >>"$LOG" 2>&1 || { fail "$name" "could not place $p"; return 1; }
    done
    [ "$unchanged" = 1 ] && snapshot >"$WORK/x-before.txt"
    run_script "$name check" "$SYS_DIR/x-$name/check.sh"
    [ "$STEP_CODE" = "$check" ] || { fail "$name" "check exited $STEP_CODE, expected $check"; return 1; }
    if [ "$apply" != - ]; then
      run_apply "$name apply" "$SYS_DIR/x-$name/apply.sh"
      [ "$STEP_CODE" = "$apply" ] || { fail "$name" "apply exited $STEP_CODE, expected $apply"; return 1; }
    fi
    if [ "$recheck" != - ]; then
      run_script "$name recheck" "$SYS_DIR/x-$name/check.sh"
      [ "$STEP_CODE" = "$recheck" ] || { fail "$name" "check after apply exited $STEP_CODE, expected $recheck"; return 1; }
    fi
    if [ "$unchanged" = 1 ]; then
      snapshot >"$WORK/x-after.txt"
      if ! diff "$WORK/x-before.txt" "$WORK/x-after.txt" >"$WORK/x-diff.txt"; then
        sed 's/^/  ~ /' "$WORK/x-diff.txt" | head -n 60 >>"$LOG"
        fail "$name" "changed $(grep -c '^[<>]' "$WORK/x-diff.txt") package/unit/file entries"
        return 1
      fi
    fi
  done
  return 0
}

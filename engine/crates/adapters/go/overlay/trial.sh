#!/bin/sh
# Fixed synthetic input only. No target-provided scripts or dependencies.
set -eu
cd /snapshot
test "$(go env GOOS)" = linux
test "$(go env GOARCH)" = arm64
test "$(go env CGO_ENABLED)" = 0
test "$(go env GOPROXY)" = off
test "$(go env GOWORK)" = off
test "$(go env GOTOOLCHAIN)" = local
test "$(id -u)" = 65534
for build in cold warm; do
    started=$(date +%s%N)
    go test -vet=off -p 2 -mod=readonly -overlay=/inputs/overlay.json -covermode=atomic -coverpkg=. -c -o /scratch/queue.test .
    elapsed=$(( ($(date +%s%N) - started) / 1000000 ))
    printf '%s_ms=%d\n' "$build" "$elapsed"
done
cd /scratch
./queue.test -test.run '^TestTrace$' -test.v -test.coverprofile=/scratch/trace.out > trace.log
grep -q '^--- PASS: TestTrace ' trace.log
./queue.test -test.run '^TestWitness$' -test.v > witness.log
grep -q '^--- PASS: TestWitness ' witness.log
status=0
./queue.test -test.run '^TestControl$' -test.v > control.log 2>&1 || status=$?
test "$status" = 1
grep -q '^--- FAIL: TestControl ' control.log
grep -q 'trace_test.go:[0-9]*: control expected a second insertion to succeed$' control.log
cd /snapshot
go tool cover -func=/scratch/trace.out > /scratch/functions
grep -Eq 'queue.go:[0-9]+:[[:space:]]+put[[:space:]]+100.0%' /scratch/functions
printf 'memory_peak_bytes=%s\n' "$(cat /sys/fs/cgroup/memory.peak)"
printf 'scratch_kib=%s\n' "$(du -sk /scratch | cut -f1)"
printf 'binary=%s\n' "$(sha256sum /scratch/queue.test | cut -d' ' -f1)"
printf 'result=trace_witness_and_control_verified\n'

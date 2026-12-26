# Fixed synthetic queue only. No package-provided paths or flags.
set -eu
cd /snapshot
test "$(go env GOOS GOARCH CGO_ENABLED GOPROXY GOWORK GOTOOLCHAIN | tr '\n' ' ')" = 'linux arm64 0 off off local '
test "$(id -u)" = 65534
case "$1" in body|witness|control) ;; *) exit 2 ;; esac
go test -vet=off -p 2 -mod=readonly -overlay=/inputs/overlay.json -covermode=atomic -coverpkg=. -c -o /scratch/queue.test .
cd /scratch
status=0
./queue.test -test.run '^TestHypertrialGenerated$' -test.v -test.coverprofile=/scratch/trace.out > trace.log 2>&1 || status=$?
if test "$1" = control; then
    test "$status" = 1
    grep -q '^--- FAIL: TestHypertrialGenerated ' trace.log
    grep -Eq 'trace_test.go:[0-9]+: step 2: expected nil error$' trace.log
else
    test "$status" = 0
    grep -q '^--- PASS: TestHypertrialGenerated ' trace.log
fi
cd /snapshot
go tool cover -func=/scratch/trace.out > /scratch/functions
if test "$1" = witness; then
    grep -Eq 'queue.go:[0-9]+:[[:space:]]+put[[:space:]]+[1-9][0-9]?\.[0-9]%' /scratch/functions
else
    grep -Eq 'queue.go:[0-9]+:[[:space:]]+put[[:space:]]+100.0%' /scratch/functions
fi
printf 'binary=%s\n' "$(sha256sum /scratch/queue.test | cut -d' ' -f1)"
printf 'result=%s\n' "$1"

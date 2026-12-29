# Extend an independently pinned local pytest image with offline test dependencies.
ARG BASE
FROM ${BASE}
USER 0:0
COPY requirements.txt /tmp/suite-requirements.txt
RUN uv pip install --python /opt/pytest/bin/python3 --no-cache --require-hashes --only-binary :all: -r /tmp/suite-requirements.txt \
 && python3 -I -B -c "import hypothesis, z3; assert hypothesis.__version__ == '6.170.40'; assert z3.get_version_string() == '5.5.0'" \
 && rm /tmp/suite-requirements.txt
USER 65534:65534

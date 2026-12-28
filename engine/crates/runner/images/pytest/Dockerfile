# Use the locally built and independently pinned Python image. Check its ID
# against the reviewed base before building. Only this test image adds pytest.
ARG BASE=hypertrial-runner-python:3.14
FROM ${BASE}
USER 0:0
COPY requirements.txt /tmp/requirements.txt
ENV PATH=/opt/pytest/bin:/usr/local/bin:/usr/bin:/bin
RUN uv venv --python /usr/local/bin/python3 /opt/pytest \
 && uv pip install --python /opt/pytest/bin/python3 --no-cache --require-hashes --only-binary :all: -r /tmp/requirements.txt \
 && python3 -I -B -c "import pytest; assert pytest.__version__ == '9.2.0'"
USER 65534:65534

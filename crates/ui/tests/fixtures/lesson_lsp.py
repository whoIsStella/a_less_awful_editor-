"""Tiny stdio language server for the isolated extension test."""

import json
import sys


def reply(request, result):
    data = json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(data)}\r\n\r\n".encode() + data)
    sys.stdout.buffer.flush()


stream = sys.stdin.buffer
while header := stream.readline():
    length = int(header.split(b":")[1])
    assert stream.readline().strip() == b""
    request = json.loads(stream.read(length))
    method = request["method"]
    params = request["params"]
    if method == "initialize":
        reply(request, {"capabilities": {"documentSymbolProvider": True, "textDocumentSync": 1}})
    elif method == "textDocument/didOpen":
        document = params["textDocument"]
        assert document["languageId"] == "lessondata"
        assert document["text"] == "{}"
    elif method == "textDocument/didChange":
        assert document["uri"] == params["textDocument"]["uri"]
        updated = json.loads(params["contentChanges"][0]["text"])
    elif method == "textDocument/documentSymbol":
        assert document["uri"] == params["textDocument"]["uri"]
        point = {"line": 0, "character": 1}
        reply(request, [{"name": next(iter(updated)), "kind": 7,
                         "range": {"start": point, "end": point}}])
    elif method == "shutdown":
        reply(request, None)
    elif method == "exit":
        break

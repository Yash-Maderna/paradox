"""Stands in for the service on this machine only: asks for a Read, an Edit and a Write."""
import json, sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
project = sys.argv[1]
steps = [('Read', {'file_path': project + '/a.ts'}),
         ('Edit', {'file_path': project + '/a.ts', 'old_string': 'base', 'new_string': 'edited by the Edit tool'}),
         ('Read', {'file_path': project + '/b.ts'}),
         ('Write', {'file_path': project + '/b.ts', 'content': 'written by the Write tool\n'})]
class H(BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'
    def log_message(self, *a): pass
    def send(self, body, kind):
        body = body.encode(); self.send_response(200); self.send_header('content-type', kind)
        self.send_header('content-length', str(len(body))); self.end_headers(); self.wfile.write(body)
    def do_HEAD(self): self.send_response(200); self.send_header('content-length', '0'); self.end_headers()
    def do_GET(self): self.send('{}', 'application/json')
    def do_POST(self):
        ask = json.loads(self.rfile.read(int(self.headers.get('content-length', 0))) or '{}')
        print(self.path, ask.get('model'), len(ask.get('tools', [])), flush=True)
        if 'count_tokens' in self.path: return self.send('{"input_tokens":10}', 'application/json')
        if '/messages' not in self.path: return self.send('{}', 'application/json')
        results = [c for m in ask['messages'] if isinstance(m['content'], list) for c in m['content'] if c.get('type') == 'tool_result']
        if results: print('result', json.dumps(results[-1])[:400], flush=True)
        tools = {t.get('name') for t in ask.get('tools', [])}
        n = len(results)
        if 'Edit' in tools and n < len(steps):
            name, args = steps[n]; block = {'type': 'tool_use', 'id': f'toolu_{n}', 'name': name, 'input': args}; why = 'tool_use'
        else: block = {'type': 'text', 'text': 'done'}; why = 'end_turn'
        message = {'id': f'msg_{n}', 'type': 'message', 'role': 'assistant', 'model': ask.get('model'), 'content': [block], 'stop_reason': why, 'stop_sequence': None, 'usage': {'input_tokens': 1, 'output_tokens': 1}}
        if not ask.get('stream'): return self.send(json.dumps(message), 'application/json')
        start = dict(block, **({'input': {}} if why == 'tool_use' else {'text': ''}))
        delta = {'type': 'input_json_delta', 'partial_json': json.dumps(block['input'])} if why == 'tool_use' else {'type': 'text_delta', 'text': 'done'}
        events = [{'type': 'message_start', 'message': dict(message, content=[], stop_reason=None)},
                  {'type': 'content_block_start', 'index': 0, 'content_block': start}, {'type': 'content_block_delta', 'index': 0, 'delta': delta},
                  {'type': 'content_block_stop', 'index': 0}, {'type': 'message_delta', 'delta': {'stop_reason': why, 'stop_sequence': None}, 'usage': {'output_tokens': 1}}, {'type': 'message_stop'}]
        self.send(''.join(f"event: {e['type']}\ndata: {json.dumps(e)}\n\n" for e in events), 'text/event-stream')
ThreadingHTTPServer(('127.0.0.1', 8199), H).serve_forever()

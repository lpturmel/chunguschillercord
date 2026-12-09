"""Data-only consent validation and generation. Never evaluates Lua."""
import hashlib
import json
import re

HEADER = '-- Generated from config/wow-keystones.json. Edit that source, then run scripts/install-wow-addon.py.\n'

def validate(config):
    if not isinstance(config, dict) or set(config) != {'characters'} or not isinstance(config['characters'], list) or len(config['characters']) > 500:
        raise ValueError('Invalid allowlist schema')
    seen = set()
    for c in config['characters']:
        if not isinstance(c, dict) or set(c) != {'name', 'realm'}:
            raise ValueError('Require name AND realm')
        n, r = c['name'], c['realm']
        if not isinstance(n, str) or not isinstance(r, str) or not n or len(n.encode()) > 64 or not n.isalpha() or not r or len(r.encode()) > 128 or not all(x.isalpha() or ('0' <= x <= '9') or x in " '-" for x in r):
            raise ValueError('Invalid character/realm')
        fold = lambda s: s.translate(str.maketrans('ABCDEFGHIJKLMNOPQRSTUVWXYZ', 'abcdefghijklmnopqrstuvwxyz'))
        key = fold(n) + '@' + fold(r.translate(str.maketrans('', '', " '-")))
        if key in seen or key.endswith('@'):
            raise ValueError('Duplicate/ambiguous identity')
        seen.add(key)
    return seen

def revision(config):
    return hashlib.sha256('\n'.join(sorted(validate(config))).encode()).hexdigest()

def render(config):
    entries = ['    { name = ' + json.dumps(c['name'], ensure_ascii=False) + ', realm = ' + json.dumps(c['realm'], ensure_ascii=False) + ' },' for c in config['characters']]
    return HEADER + 'CCCKeyRecorderAllowlist = {\n' + '\n'.join(entries) + '\n}\nCCCKeyRecorderAllowlistRevision = "' + revision(config) + '"\n'

class LiteralLua:
    def __init__(self, text):
        if len(text.encode()) > 65536:
            raise ValueError('Allowlist Lua exceeds size limit')
        self.text, self.pos = text, 0
    def ws(self):
        while True:
            m = re.match(r'\s*', self.text[self.pos:]); self.pos += m.end()
            if self.text.startswith('--', self.pos):
                if self.text.startswith('--[', self.pos): raise ValueError('Long comments unsupported')
                end = self.text.find('\n', self.pos); self.pos = len(self.text) if end < 0 else end + 1
            else: return
    def token(self, token):
        self.ws()
        if not self.text.startswith(token, self.pos): raise ValueError('Unsupported Lua: expected ' + token)
        self.pos += len(token)
    def peek(self, token):
        self.ws(); return self.text.startswith(token, self.pos)
    def word(self):
        self.ws(); m = re.match(r'[A-Za-z_][A-Za-z_0-9]*', self.text[self.pos:])
        if not m: raise ValueError('Expected literal field')
        self.pos += m.end(); return m.group()
    def string(self):
        self.ws()
        if self.pos >= len(self.text) or self.text[self.pos] not in "\"'": raise ValueError('Expected quoted literal')
        quote = self.text[self.pos]; self.pos += 1; out = []
        while self.pos < len(self.text):
            c = self.text[self.pos]; self.pos += 1
            if c == quote: return ''.join(out)
            if ord(c) < 32: raise ValueError('Control in string')
            if c == '\\':
                if self.pos >= len(self.text): raise ValueError('Truncated escape')
                c = self.text[self.pos]; self.pos += 1
                if c not in "\\\"'": raise ValueError('Unsupported string escape')
            out.append(c)
        raise ValueError('Unterminated string')
    def character(self):
        self.token('{'); fields = {}
        while not self.peek('}'):
            if self.peek('['):
                self.token('['); key = self.string(); self.token(']')
            else: key = self.word()
            self.token('='); value = self.string()
            if key in fields: raise ValueError('Duplicate Lua field')
            fields[key] = value
            if self.peek(',') or self.peek(';'): self.pos += 1
            elif not self.peek('}'): raise ValueError('Missing separator')
        self.token('}'); return fields
    def parse(self):
        self.token('CCCKeyRecorderAllowlist'); self.token('='); self.token('{'); entries = []
        while not self.peek('}'):
            if len(entries) >= 500: raise ValueError('Too many entries')
            entries.append(self.character())
            if self.peek(',') or self.peek(';'): self.pos += 1
            elif not self.peek('}'): raise ValueError('Missing separator')
        self.token('}'); declared = None
        if self.peek('CCCKeyRecorderAllowlistRevision'):
            self.token('CCCKeyRecorderAllowlistRevision'); self.token('='); declared = self.string()
            if not re.fullmatch('[0-9a-f]{64}', declared): raise ValueError('Invalid revision')
        self.ws()
        if self.pos != len(self.text): raise ValueError('Trailing/executable Lua rejected')
        config = {'characters': entries}; validate(config); return config, declared

def parse_installed(text):
    return LiteralLua(text).parse()

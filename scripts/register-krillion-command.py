#!/usr/bin/env python3
"""Targeted guild registration of /krillion-play; never bulk overwrites or deletes commands."""
import argparse
import json
import os
import subprocess
import sys
import urllib.error
import urllib.request
from pathlib import Path

NAME = "krillion-play"
DESCRIPTION = "Play today's Krillion daily dive privately"
PAYLOAD = {"name": NAME, "description": DESCRIPTION, "type": 1, "options": []}
REQUIRED = ('DISCORD_APPLICATION_ID', 'DISCORD_GUILD_ID', 'DISCORD_BOT_TOKEN')

class SafeError(ValueError):
    """Only controlled, credential-free text belongs in these messages."""

class RegistrationFailure(Exception):
    def __init__(self, stage, cause, write_attempted=False):
        self.stage, self.cause, self.write_attempted = stage, cause, write_attempted

def credentials(values):
    missing = [key for key in REQUIRED if not values.get(key, '').strip()]
    if missing:
        raise SafeError('Missing required settings: ' + ', '.join(missing) + '. Fly secrets are not automatically local shell variables; use --fly-app chunguschillercord or an existing credential-bearing environment.')
    for key in REQUIRED[:2]:
        try: snowflake(values[key].strip())
        except ValueError: raise SafeError(key + ' must be a positive numeric Discord ID') from None
    return tuple(values[key].strip() for key in REQUIRED)

def fly_credentials(app, machine=None, runner=subprocess.run):
    # Read existing injected settings into memory only. No provisioning, file writes, or token output.
    command = "/bin/sh -c 'printf \"%s\\n\" \"$DISCORD_APPLICATION_ID\" \"$DISCORD_GUILD_ID\" \"$DISCORD_BOT_TOKEN\"'"
    args = ['fly', 'ssh', 'console', '--app', app, '--quiet', '--command', command]
    if machine: args.extend(['--machine', machine])
    try:
        result = runner(args, capture_output=True, text=True, timeout=60)
    except FileNotFoundError:
        raise SafeError('Fly CLI is unavailable; install/sign in to the existing Fly CLI or use an existing credential-bearing environment.') from None
    except (OSError, subprocess.TimeoutExpired):
        raise SafeError('Read-only Fly runtime lookup failed or timed out. Check Fly login and that the selected existing app machine is running.') from None
    if result.returncode:
        # Never echo stdout/stderr: runtime lookup may contain credentials.
        raise SafeError('Read-only Fly runtime lookup failed. Check Fly login/app access and that the existing machine is running. No Discord write attempted.')
    lines = result.stdout.splitlines()
    if len(lines) != 3:
        raise SafeError('Unexpected Fly runtime lookup response; credentials were not printed. No Discord write attempted.')
    return credentials(dict(zip(REQUIRED, lines)))

def failure_details(error):
    """Whitelist Discord metadata; never print raw bodies, URLs, headers, or exception text."""
    if isinstance(error, SafeError): return str(error)
    if isinstance(error, urllib.error.HTTPError):
        detail = {401: 'bot authentication rejected', 403: 'bot cannot access this application/guild', 404: 'application/guild/command not found', 429: 'rate limited'}.get(error.code, 'request rejected')
        fields = []
        try:
            body = json.loads(error.read(16385))
            code = body.get('code')
            reasons = {10002: 'unknown application', 10004: 'unknown guild', 10063: 'unknown application command', 50001: 'missing access', 50013: 'missing permissions', 50035: 'invalid form body'}
            if isinstance(code, int): fields.append('Discord code ' + str(code) + (' (' + reasons[code] + ')' if code in reasons else ''))
            retry = body.get('retry_after')
            if isinstance(retry, (int, float)) and 0 <= retry <= 86400: fields.append('retry after ' + str(retry) + ' seconds')
            errors = body.get('errors', {})
            if isinstance(errors, dict):
                invalid = sorted(set(errors) & {'name', 'description', 'type', 'options', 'application_id', 'guild_id'})
                if invalid: fields.append('invalid fields: ' + ', '.join(invalid))
        except (ValueError, TypeError, AttributeError, OSError): pass
        finally: error.close()
        return f'HTTP {error.code}: {detail}' + ('; ' + '; '.join(fields) if fields else '')
    if isinstance(error, urllib.error.URLError):
        return 'Discord connection/TLS lookup failed; check connectivity and Python certificate configuration.'
    if isinstance(error, json.JSONDecodeError): return 'Discord returned malformed JSON.'
    if isinstance(error, (OSError, TimeoutError)): return 'A file or network operation failed; check the env-file path and connectivity.'
    return 'Unexpected Discord response; registration could not be verified.'

def snowflake(value):
    if not value or not value.isascii() or not value.isdigit() or not 0 < int(value) < 2**64:
        raise ValueError("Discord IDs must be positive numeric snowflakes")
    return str(int(value))

def load_env(path):
    """Read ordinary dotenv assignments without executing a shell or printing values."""
    for line in Path(path).read_text().splitlines():
        line=line.strip()
        if not line or line.startswith('#'): continue
        if line.startswith('export '): line=line[7:]
        if '=' not in line: raise SafeError("Invalid dotenv assignment; use KEY=value lines without shell commands")
        key,value=line.split('=',1);key=key.strip();value=value.strip()
        if not key or not key.replace('_','').isalnum() or not key[0].isalpha(): raise SafeError("Invalid dotenv setting name")
        if len(value)>1 and value[0]==value[-1] and value[0] in "\"'":value=value[1:-1]
        os.environ.setdefault(key,value)

def request(method,url,payload,token):
    data=None if payload is None else json.dumps(payload).encode()
    req=urllib.request.Request(url,data=data,method=method,headers={"Authorization":"Bot "+token,"Content-Type":"application/json","User-Agent":"chunguschillercord targeted krillion-play registration"})
    # Never follow redirects carrying the existing bot token.
    class NoRedirect(urllib.request.HTTPRedirectHandler):
        def redirect_request(self,*args,**kwargs): return None
    with urllib.request.build_opener(NoRedirect).open(req,timeout=20) as response:
        if int(response.headers.get('Content-Length','0'))>262144:raise ValueError("Registration response exceeds bounds")
        content=response.read(262145)
        if len(content)>262144:raise ValueError("Registration response exceeds bounds")
        return json.loads(content)

def register(application,guild,token,transport=request,check_only=False):
    application=snowflake(application);guild=snowflake(guild)
    collection=f"https://discord.com/api/v10/applications/{application}/guilds/{guild}/commands"
    def call(method, url, payload, stage, write_attempted=False):
        try: return transport(method, url, payload, token)
        except (OSError, ValueError, TypeError, KeyError) as error:
            raise RegistrationFailure(stage, error, write_attempted) from None
    before=call('GET',collection+'?with_localizations=true',None,'reading current guild commands')
    if not isinstance(before,list) or not all(isinstance(c,dict) and 'id' in c for c in before):raise SafeError("Unexpected current guild command listing; no Discord write attempted.")
    existing=[c for c in before if c.get('name')==NAME and c.get('type',1)==1]
    if len(existing)>1:raise ValueError("Ambiguous target command")
    target=existing[0] if existing else None
    unchanged=target is not None and target.get('description')==DESCRIPTION and target.get('options',[])==[]
    action='unchanged' if unchanged else ('update' if target else 'create')
    if check_only or unchanged:return action
    if target:
        command_id=snowflake(str(target.get('id','')))
        result=call('PATCH',collection+'/'+command_id,{"description":DESCRIPTION,"options":[]},'updating only /krillion-play',True)
    else:result=call('POST',collection,PAYLOAD,'creating only /krillion-play',True)
    if not isinstance(result,dict) or result.get('name')!=NAME or str(result.get('application_id'))!=application or (result.get('guild_id') is not None and str(result['guild_id'])!=guild):
        raise RegistrationFailure('validating the write response',SafeError('Unexpected target identity in Discord response.'),True)
    after=call('GET',collection+'?with_localizations=true',None,'confirming the guild command after the write',True)
    if not isinstance(after,list) or not all(isinstance(c,dict) and 'id' in c for c in after):raise RegistrationFailure('confirming the guild command after the write',SafeError('Unexpected guild command listing.'),True)
    indexed={str(c['id']):c for c in after}
    confirmed=indexed.get(str(result.get('id','')), {})
    if confirmed.get('name')!=NAME or confirmed.get('description')!=DESCRIPTION or confirmed.get('options',[])!=[]:
        raise RegistrationFailure('confirming the target after the write',SafeError('/krillion-play is not confirmed in this guild.'),True)
    # A concurrent external editor may change version timestamps; content must stay intact.
    for command in before:
        if target and command['id']==target['id']:continue
        old={k:v for k,v in command.items() if k!='version'}
        new={k:v for k,v in indexed.get(str(command['id']),{}).items() if k!='version'}
        if old!=new:raise RegistrationFailure('checking unrelated commands after the write',SafeError('An unrelated command changed concurrently; inspect Discord registrations.'),True)
    return action

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--env-file',help='optional existing dotenv file, read without shell execution')
    parser.add_argument('--dry-run',action='store_true',help='offline plan only; no credentials or network')
    parser.add_argument('--check',action='store_true',help='read existing guild commands and show plan without changing them')
    parser.add_argument('--fly-app',help='reuse existing Fly runtime Discord settings in memory; never print/copy secrets')
    parser.add_argument('--fly-machine',help='optional existing machine ID for the read-only Fly runtime lookup')
    args=parser.parse_args()
    try:
        if args.env_file:load_env(args.env_file)
        if args.dry_run:
            print(f"Target: /{NAME}; GET existing guild commands, then PATCH its ID or POST just this command. No DELETE/PUT/global mutation.")
            print(json.dumps(PAYLOAD));return 0
        application,guild,token=fly_credentials(args.fly_app,args.fly_machine) if args.fly_app else credentials(os.environ)
        action=register(application,guild,token,check_only=args.check)
        print(f"/{NAME}: {action}{' (read-only plan)' if args.check else ''}. All other guild/global commands preserved.")
        return 0
    except RegistrationFailure as error:
        print('Registration failed while ' + error.stage + ': ' + failure_details(error.cause),file=sys.stderr)
        print('A targeted write may have reached Discord; run --check before retrying.' if error.write_attempted else 'No Discord write attempted.',file=sys.stderr)
    except (OSError,ValueError,TypeError,KeyError) as error:
        print(failure_details(error),file=sys.stderr)
        print('No bulk overwrite was attempted.',file=sys.stderr)
    return 1

if __name__=='__main__':raise SystemExit(main())

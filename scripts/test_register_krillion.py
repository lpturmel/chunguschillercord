import copy
import importlib.util
import io
import os
import subprocess
import unittest
from pathlib import Path
from unittest.mock import patch

spec=importlib.util.spec_from_file_location('registration',Path(__file__).with_name('register-krillion-command.py'))
module=importlib.util.module_from_spec(spec);spec.loader.exec_module(module)
class RegistrationTests(unittest.TestCase):
    def fixture(self,target=False):
        commands=[{'id':str(n),'application_id':'10','guild_id':'20','name':name,'type':kind,'description':'existing','version':'v1'} for n,(name,kind) in enumerate([('keys',1),('league',1),('valorant',1),('Inspect',2),('Quote',3)],1)]
        if target:commands.append({'id':'50','application_id':'10','guild_id':'20','name':module.NAME,'type':1,'description':'old','default_member_permissions':'8'})
        requests=[]
        def transport(method,url,payload,token):
            requests.append((method,url,copy.deepcopy(payload)))
            if method=='GET':return copy.deepcopy(commands)
            self.assertNotIn(method,['PUT','DELETE']);self.assertIn('/guilds/20/commands',url)
            if method=='POST':
                created={**payload,'id':'60','application_id':'10','guild_id':'20'};commands.append(created);return copy.deepcopy(created)
            if method=='PATCH':
                self.assertTrue(url.endswith('/50'));commands[-1].update(payload);return copy.deepcopy(commands[-1])
            self.fail('Unexpected mutation')
        return commands,requests,transport
    def test_create_preserves_every_existing_type(self):
        commands,requests,transport=self.fixture();before=copy.deepcopy(commands)
        self.assertEqual(module.register('10','20','not-a-real-token',transport),'create')
        self.assertEqual(commands[:5],before);self.assertEqual([r[0] for r in requests],['GET','POST','GET'])
    def test_update_preserves_permissions_and_other_commands(self):
        commands,requests,transport=self.fixture(True);before=copy.deepcopy(commands[:5])
        self.assertEqual(module.register('10','20','fixture',transport),'update')
        self.assertEqual(commands[:5],before);self.assertEqual(commands[-1]['default_member_permissions'],'8')
        self.assertEqual([r[0] for r in requests],['GET','PATCH','GET'])
        requests.clear();self.assertEqual(module.register('10','20','fixture',transport),'unchanged');self.assertEqual([r[0] for r in requests],['GET'])
    def test_read_only_plan_does_not_register(self):
        _,requests,transport=self.fixture()
        self.assertEqual(module.register('10','20','fixture',transport,True),'create');self.assertEqual([r[0] for r in requests],['GET'])
    def test_bad_ids_stop_before_network(self):
        for bad in ['0','secret','10/commands','-1']:
            with self.assertRaises(ValueError):module.register(bad,'20','fixture',lambda *args:self.fail('network'))
    def test_missing_local_discord_settings_are_named_before_network(self):
        with patch.dict(os.environ, {'TURSO_DATABASE_URL':'unused'}, clear=True):
            with patch.object(module, 'request', side_effect=AssertionError('network')):
                with patch.object(module.sys, 'argv', ['register', '--check']):
                    output=io.StringIO()
                    with patch.object(module.sys, 'stderr', output):self.assertEqual(module.main(),1)
        self.assertIn('Missing required settings: DISCORD_APPLICATION_ID, DISCORD_GUILD_ID, DISCORD_BOT_TOKEN',output.getvalue())
        self.assertIn('--fly-app chunguschillercord',output.getvalue())
    def test_offline_dry_run_needs_no_credentials_or_fly(self):
        with patch.dict(os.environ, {}, clear=True), patch.object(module.sys,'argv',['register','--dry-run','--fly-app','example']), patch.object(module,'fly_credentials',side_effect=AssertionError('runtime lookup')), patch.object(module.sys,'stdout',io.StringIO()):
            self.assertEqual(module.main(),0)
    def test_existing_fly_credentials_stay_in_memory(self):
        calls=[]
        def runner(args,**kwargs):
            calls.append((args,kwargs))
            return subprocess.CompletedProcess(args,0,'10\n20\nprivate-test-token\n','')
        self.assertEqual(module.fly_credentials('existing-app','machine',runner),('10','20','private-test-token'))
        self.assertIn('--machine',calls[0][0]);self.assertTrue(calls[0][1]['capture_output'])
        self.assertNotIn('private-test-token',' '.join(calls[0][0]))
    def test_failed_fly_lookup_does_not_echo_credential_output(self):
        def runner(args,**kwargs):return subprocess.CompletedProcess(args,1,'private-test-token','private-test-token')
        with self.assertRaises(module.SafeError) as caught:module.fly_credentials('existing-app',runner=runner)
        self.assertNotIn('private-test-token',str(caught.exception))
    def test_http_diagnostics_only_print_safe_metadata(self):
        body={'code':50035,'message':'private-test-token','errors':{'name':{'_errors':[{'message':'private-test-token'}]},'private-test-token':{}}}
        error=module.urllib.error.HTTPError('https://example.invalid/private-test-token',400,'private-test-token',{},io.BytesIO(module.json.dumps(body).encode()))
        details=module.failure_details(error)
        error.close()
        self.assertIn('HTTP 400',details);self.assertIn('Discord code 50035',details);self.assertIn('invalid fields: name',details)
        self.assertNotIn('private-test-token',details)
    def test_optional_guild_id_write_response_is_confirmed_by_guild_get(self):
        commands,requests,transport=self.fixture()
        def optional_guild(method,url,payload,token):
            result=transport(method,url,payload,token)
            if method=='POST':result.pop('guild_id')
            return result
        self.assertEqual(module.register('10','20','fixture',optional_guild),'create')
        self.assertEqual([r[0] for r in requests],['GET','POST','GET'])
    def test_failed_confirmation_marks_write_as_uncertain_and_retry_check_only(self):
        _,requests,transport=self.fixture()
        def failure(method,url,payload,token):
            if len(requests)==2:raise module.urllib.error.URLError('private-test-token')
            return transport(method,url,payload,token)
        with self.assertRaises(module.RegistrationFailure) as caught:module.register('10','20','fixture',failure)
        self.assertTrue(caught.exception.write_attempted)
        self.assertIn('confirming',caught.exception.stage)
        self.assertNotIn('private-test-token',module.failure_details(caught.exception.cause))
if __name__=='__main__':unittest.main()

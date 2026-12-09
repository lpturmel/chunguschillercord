import unittest
from keystone_allowlist import validate, revision, render, parse_installed

class ConsentTests(unittest.TestCase):
    def setUp(self):
        self.config={'characters':[{'name':'Example','realm':"Zul'jin"},{'name':'Éclair','realm':'Sargeras'}]}
    def test_literal_roundtrip_and_empty_deny(self):
        self.assertEqual(parse_installed(render(self.config)),(self.config,revision(self.config)))
        self.assertEqual(parse_installed(render({'characters':[]}))[0],{'characters':[]})
    def test_adopts_exact_spelling_without_executing(self):
        text="-- edited\nCCCKeyRecorderAllowlist = {{realm=\"Zul'jin\", name='Example'}, {name='Éclair', realm='Sargeras'}}"
        self.assertEqual(parse_installed(text)[0],self.config)
        for suffix in ['\nos.execute("BAD")','; print("BAD")']:
            with self.assertRaises(ValueError):parse_installed(text+suffix)
        for text in ['CCCKeyRecorderAllowlist = getRoster()', 'CCCKeyRecorderAllowlist = {{name="Example",realm="Zuljin",name="Other"}}']:
            with self.assertRaises(ValueError):parse_installed(text)
    def test_duplicate_ambiguous_and_unicode_identity(self):
        bad={'characters':[{'name':'Example','realm':"Zul'jin"},{'name':'EXAMPLE','realm':'Zul-Jin'}]}
        with self.assertRaises(ValueError):validate(bad)
        a={'characters':[{'name':'Éclair','realm':'Sargeras'}]};b={'characters':[{'name':'éclair','realm':'Sargeras'}]}
        self.assertNotEqual(revision(a),revision(b))
    def test_revision_ignores_order_case_and_punctuation_only(self):
        a={'characters':[{'name':'Example','realm':"Zul'jin"}]};b={'characters':[{'name':'EXAMPLE','realm':'Zul-Jin'}]}
        self.assertEqual(revision(a),revision(b))
        self.assertNotEqual(revision(a),revision({'characters':[]}))

if __name__=='__main__': unittest.main()

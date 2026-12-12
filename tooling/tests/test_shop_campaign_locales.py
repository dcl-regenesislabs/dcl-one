import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


class ShopCampaignLocalesTest(unittest.TestCase):
    def test_the_campaign_locales_are_the_web_language_list(self):
        # A Shop campaign speaks the web's languages: shop-api accepts a text in exactly the locales Sites offers,
        # English first, which the clients fall back to. This runs on a change to either side.
        rust = (ROOT / 'services/catalyst/shop/src/campaigns/content.rs').read_text()
        declared = re.search(r'pub const LOCALES: &\[&str\] = &\[([^\]]*)\];', rust)
        self.assertIsNotNone(declared, 'content.rs declares LOCALES')
        locales = re.findall(r'"([^"]+)"', declared.group(1))
        web = (ROOT / 'library/ui/apps/sites/chrome/sites-locale.ts').read_text()
        self.assertIn('export const SITES_LANGUAGES = [', web)
        block = web.split('export const SITES_LANGUAGES = [', 1)[1].split('] as const', 1)[0]
        self.assertEqual(locales, re.findall(r"code: '([^']+)'", block))
        self.assertEqual(locales[0], 'en')


if __name__ == '__main__':
    unittest.main()

"""Fresh Chromium instance, also embedded for optional execution-node browsers."""
import os

from playwright.async_api import async_playwright


class Browser:
    def __init__(self, *, allow_local=False):
        self.allow_local = allow_local

    async def __aenter__(self):
        self.engine = await async_playwright().start()
        try:
            self.browser = await self.engine.chromium.launch(
                chromium_sandbox=True, env={"HOME": os.environ["HOME"], "PATH": os.environ["PATH"]})
            self.page = await self.browser.new_page(accept_downloads=False,
                                                    viewport={"width": 1280, "height": 800})
            self.page.set_default_timeout(5000)
            return self
        except BaseException:
            await self.engine.stop()
            raise

    async def __aexit__(self, *_):
        try:
            await self.browser.close()
        finally:
            await self.engine.stop()

    async def capture(self):
        return await self.page.screenshot(type="jpeg", quality=73, timeout=5000)

    async def dispatch(self, event):
        page = self.page
        action = event["action"]
        if action == "navigate":
            from urllib.parse import urlsplit
            url = event["url"]
            target = urlsplit(url)
            local = (self.allow_local and target.scheme == "http" and
                     target.hostname in ("localhost", "127.0.0.1", "::1"))
            if not target.hostname or not (local or target.scheme == "https"):
                raise ValueError("HTTPS required")
            await page.goto(url, wait_until="commit")
        elif action == "tap":
            await page.mouse.click(event["x"], event["y"])
        elif action == "swipe":
            await page.mouse.move(event["x"], event["y"])
            await page.mouse.wheel(event["x"] - event["endX"], event["y"] - event["endY"])
        elif action == "text":
            await page.keyboard.insert_text(event["text"])
        elif action == "key":
            key = event["key"]
            if key == "Back":
                await page.go_back(wait_until="commit")
            elif key in ("Enter", "Tab", "Backspace", "Escape", "ArrowUp", "ArrowDown", "ArrowRight", "ArrowLeft"):
                await page.keyboard.press(key)

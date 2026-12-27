"""Fresh Chromium instance, also embedded for optional execution-node browsers."""

import asyncio
import os

from playwright.async_api import Error as BrowserError
from playwright.async_api import async_playwright


class Browser:
    def __init__(self, *, allow_local=False):
        self.allow_local = allow_local

    async def __aenter__(self):
        self.engine = await async_playwright().start()
        try:
            self.browser = await self.engine.chromium.launch(
                chromium_sandbox=True, env={"HOME": os.environ["HOME"], "PATH": os.environ["PATH"]}
            )
            self.context = await self.browser.new_context(
                accept_downloads=False, viewport={"width": 1280, "height": 800}
            )
            self.context.set_default_timeout(5000)
            await self.context.new_page()
            return self
        except BaseException:
            await self.engine.stop()
            raise

    async def __aexit__(self, *_):
        try:
            await self.browser.close()
        finally:
            await self.engine.stop()

    @property
    def page(self):
        # Playwright keeps creation order and removes closed tabs. A login
        # popup becomes the active display until it closes.
        pages = self.context.pages
        if not pages:
            raise BrowserError("Browser closed")
        return pages[-1]

    async def capture(self):
        async with asyncio.timeout(6):
            while True:
                page = self.page
                try:
                    frame = await page.screenshot(type="jpeg", quality=73, timeout=5000)
                except BrowserError:
                    if page.is_closed() and self.context.pages:
                        continue
                    raise
                if page is self.page:
                    return frame

    async def dispatch(self, event):
        page = self.page
        action = event["action"]
        if action == "navigate":
            from urllib.parse import urlsplit

            url = event["url"]
            target = urlsplit(url)
            local = (
                self.allow_local
                and target.scheme == "http"
                and target.hostname in ("localhost", "127.0.0.1", "::1")
            )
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
                response = await page.go_back(wait_until="commit")
                if response is None and len(self.context.pages) > 1 and not page.is_closed():
                    await page.close()
            elif key in (
                "Enter",
                "Tab",
                "Backspace",
                "Escape",
                "ArrowUp",
                "ArrowDown",
                "ArrowRight",
                "ArrowLeft",
            ):
                await page.keyboard.press(key)
            else:
                raise ValueError("Unsupported browser key")

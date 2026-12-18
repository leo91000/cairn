package build.cairn.app.data

import java.net.InetAddress
import okhttp3.HttpUrl
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.mockwebserver.MockWebServer

// OkHttp can prefer ::1 for localhost, where another listener may own this same port.
internal fun MockWebServer.startLoopback(): HttpUrl {
    val host = "127.0.0.1"
    start(InetAddress.getByName(host), 0)
    return "http://$host:$port/".toHttpUrl()
}

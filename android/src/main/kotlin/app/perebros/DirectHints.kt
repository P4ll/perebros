package app.perebros

import java.net.DatagramPacket
import java.net.Inet4Address
import java.net.InetAddress

internal class DirectHints(owner: Inet4Address, private val port: Int) {
    private val local = owner.hostAddress
    private val prefix = local.substringBeforeLast('.') + "."
    private val announcement = "Perebros/1 $port".toByteArray(Charsets.US_ASCII)

    fun client(address: InetAddress?): Endpoint? {
        val host = (address as? Inet4Address)?.hostAddress ?: return null
        return Endpoint(host, port).takeIf { host != local && host.startsWith(prefix) && isPrivateIpv4(host) }
    }

    fun announcement(packet: DatagramPacket): Endpoint? {
        if (packet.length != announcement.size || announcement.indices.any { announcement[it] != packet.data[packet.offset + it] }) {
            return null
        }
        return client(packet.address)
    }
}

package com.etphonehome.relay

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.IOException
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit

class TunPumpTest {

    private class FakeTun : PacketPort {
        val incoming = LinkedBlockingQueue<ByteArray>()   // kernel -> pump
        val written = mutableListOf<ByteArray>()          // pump -> kernel
        @Volatile var failWrites = false
        @Volatile var closed = false
        private val EOF = ByteArray(0)
        override fun read(buf: ByteArray): Int {
            val p = incoming.take()
            if (p === EOF) return -1
            System.arraycopy(p, 0, buf, 0, p.size)
            return p.size
        }
        override fun write(buf: ByteArray, len: Int) {
            if (failWrites) throw IOException("tun gone")
            written += buf.copyOf(len)
        }
        override fun close() { closed = true; incoming.put(EOF) }
    }

    private fun ipv4(src: String, dst: String = "93.184.216.34", payload: Int = 8, version: Int = 4, ihl: Int = 5, total: Int? = null): ByteArray {
        val len = ihl * 4 + payload
        val p = ByteArray(len)
        p[0] = ((version shl 4) or ihl).toByte()
        val t = total ?: len
        p[2] = (t shr 8).toByte(); p[3] = t.toByte()
        p[8] = 64; p[9] = 17
        src.split(".").forEachIndexed { i, s -> p[12 + i] = s.toInt().toByte() }
        dst.split(".").forEachIndexed { i, s -> p[16 + i] = s.toInt().toByte() }
        return p
    }

    private fun pump(tun: FakeTun, out: MutableList<ByteArray> = mutableListOf(), mtu: Int = 1400) =
        TunPump(tun, "10.0.0.0/30", { synchronized(out) { out += it } }, mtu).also { it.start() }

    @Test
    fun filterRefusedPacketsNeverReachTheKernelAndAreCounted() {
        val tun = FakeTun(); val p = pump(tun)
        p.packetFilter = { pkt -> pkt[19].toInt() != 99 }   // block dst x.x.x.99
        assertFalse(p.fromDesktop(ipv4("10.0.0.1", dst = "1.2.3.99")))
        assertTrue(p.fromDesktop(ipv4("10.0.0.1", dst = "1.2.3.4")))
        assertEquals(1, tun.written.size)
        assertEquals(1, p.filtered)
        assertEquals(1, p.packetsToKernel)
        p.packetFilter = null
        assertTrue(p.fromDesktop(ipv4("10.0.0.1", dst = "1.2.3.99")))
        assertEquals(2, tun.written.size)
        p.close()
    }

    @Test
    fun forwardsAWellFormedPacketFromInsideTheSubnet() {
        val tun = FakeTun(); val p = pump(tun)
        val pkt = ipv4("10.0.0.1")
        assertTrue(p.fromDesktop(pkt))
        assertEquals(1, tun.written.size)
        assertArrayEquals(pkt, tun.written[0])
        assertEquals(1, p.packetsToKernel)
        assertEquals(0, p.dropped)
        p.close()
    }

    @Test
    fun countsBytesInBothDirectionsAndNotDroppedPackets() {
        val tun = FakeTun(); val out = mutableListOf<ByteArray>(); val p = pump(tun, out)
        assertTrue(p.fromDesktop(ipv4("10.0.0.1", payload = 8)))   // 28 bytes
        assertFalse(p.fromDesktop(ipv4("192.168.1.5", payload = 100)))
        tun.incoming.put(ipv4("93.184.216.34", "10.0.0.1", payload = 20))   // 40 bytes
        val end = System.currentTimeMillis() + 3000
        while (p.packetsToDesktop < 1 && System.currentTimeMillis() < end) Thread.sleep(10)
        assertEquals(28L, p.bytesToKernel)
        assertEquals(40L, p.bytesToDesktop)
        p.close()
    }

    @Test
    fun dropsSpoofedSourcesOutsideTheSubnet() {
        val tun = FakeTun(); val p = pump(tun)
        assertFalse(p.fromDesktop(ipv4("10.0.0.4")))   // first address after the /30
        assertFalse(p.fromDesktop(ipv4("192.168.1.5")))
        assertFalse(p.fromDesktop(ipv4("9.255.255.255")))
        assertFalse(p.fromDesktop(ipv4("10.0.1.1")))    // right last octet, wrong network
        assertFalse(p.fromDesktop(ipv4("11.0.0.0")))
        assertFalse(p.fromDesktop(ipv4("192.168.1.0")))
        assertTrue(p.fromDesktop(ipv4("10.0.0.3")))     // last address inside
        assertTrue(p.fromDesktop(ipv4("10.0.0.0")))     // first address inside
        assertEquals(6, p.dropped)
        assertEquals(2, tun.written.size)
        p.close()
    }

    @Test
    fun dropsMalformedPackets() {
        val tun = FakeTun(); val p = pump(tun)
        assertFalse(p.fromDesktop(ByteArray(19)))                       // too short
        assertFalse(p.fromDesktop(ipv4("10.0.0.1", version = 6)))       // not IPv4
        assertFalse(p.fromDesktop(ipv4("10.0.0.1", ihl = 4)))           // header below 20 bytes
        assertFalse(p.fromDesktop(ipv4("10.0.0.1", total = 40)))        // length field != buffer
        assertFalse(p.fromDesktop(ipv4("10.0.0.1", total = 0)))
        assertFalse(p.fromDesktop(ipv4("10.0.0.1", payload = 1600)))    // bigger than MTU + slack
        assertEquals(6, p.dropped)
        assertTrue(tun.written.isEmpty())
        // the size limit is inclusive: exactly mtu + 100 is accepted
        assertTrue(p.fromDesktop(ipv4("10.0.0.1", payload = 1500 - 20)))
        p.close()
    }

    @Test
    fun ihlLargerThanThePacketIsRejected() {
        val tun = FakeTun(); val p = pump(tun)
        val pkt = ipv4("10.0.0.1", payload = 0)
        pkt[0] = 0x4f.toByte()                                          // header says 60 bytes, packet has 20
        assertFalse(p.fromDesktop(pkt))
        p.close()
    }

    @Test
    fun deliversKernelPacketsToTheDesktop() {
        val tun = FakeTun(); val out = mutableListOf<ByteArray>()
        val p = pump(tun, out)
        val a = ipv4("93.184.216.34", "10.0.0.1"); val b = ipv4("1.1.1.1", "10.0.0.1", payload = 30)
        tun.incoming.put(a); tun.incoming.put(b)
        val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(5)
        while (p.packetsToDesktop < 2 && System.nanoTime() < deadline) Thread.sleep(10)
        synchronized(out) {
            assertEquals(2, out.size)
            assertArrayEquals(a, out[0]); assertArrayEquals(b, out[1])
        }
        assertEquals(2, p.packetsToDesktop)
        p.close()
    }

    @Test
    fun tunWriteFailureDropsInsteadOfThrowing() {
        val tun = FakeTun(); val p = pump(tun)
        tun.failWrites = true
        assertFalse(p.fromDesktop(ipv4("10.0.0.1")))
        assertEquals(1, p.dropped)
        assertEquals(0, p.packetsToKernel)
        p.close()
    }

    @Test
    fun closeClosesTheDeviceAndStopsAcceptingPackets() {
        val tun = FakeTun(); val p = pump(tun)
        p.close()
        assertTrue(tun.closed)
        assertFalse(p.fromDesktop(ipv4("10.0.0.1")))
        assertEquals(1, p.dropped)
    }

    @Test
    fun endOfStreamStopsThePump() {
        val tun = FakeTun(); val p = pump(tun)
        tun.incoming.put(ByteArray(0)) // empty read (n == 0) is skipped, not fatal
        tun.close()                    // EOF
        val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(5)
        while (p.fromDesktop(ipv4("10.0.0.1")) && System.nanoTime() < deadline) Thread.sleep(10)
        assertFalse(p.fromDesktop(ipv4("10.0.0.1")))
        p.close()
    }

    @Test(expected = IllegalStateException::class)
    fun startTwiceIsAnError() {
        val tun = FakeTun(); val p = pump(tun)
        try { p.start() } finally { p.close() }
    }

    @Test(expected = IllegalArgumentException::class)
    fun rejectsADangerousSubnet() {
        TunPump(FakeTun(), "0.0.0.0/0", {})
    }

    @Test
    fun aMinimalTwentyByteAndAnOptionHeaderPacketAreAccepted() {
        val tun = FakeTun(); val p = pump(tun)
        assertTrue(p.fromDesktop(ipv4("10.0.0.1", payload = 0)))             // size == ihl == 20
        assertTrue(p.fromDesktop(ipv4("10.0.0.1", payload = 0, ihl = 6)))    // 24-byte header, size == ihl
        assertEquals(0, p.dropped)
        p.close()
    }

    @Test
    fun rejectedSubnetExplainsWhy() {
        val e = try { TunPump(FakeTun(), "0.0.0.0/0", {}); null } catch (e: IllegalArgumentException) { e }
        assertTrue(e != null && e.message!!.isNotBlank())
    }

    @Test
    fun emptyReadsAreSkippedAndTheLoopKeepsRunning() {
        val tun = FakeTun(); val out = mutableListOf<ByteArray>()
        val p = pump(tun, out)
        tun.incoming.put(ByteArray(0))
        val a = ipv4("93.184.216.34", "10.0.0.1")
        tun.incoming.put(a)
        val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(5)
        while (p.packetsToDesktop < 1 && System.nanoTime() < deadline) Thread.sleep(10)
        assertEquals(1, p.packetsToDesktop)
        synchronized(out) { assertEquals(1, out.size) }
        p.close()
    }

    @Test
    fun readerIsADaemonThreadAndCloseWaitsForIt() {
        val tun = FakeTun()
        val seen = java.util.concurrent.atomic.AtomicReference<Thread>()
        val inCallback = java.util.concurrent.CountDownLatch(1)
        val p = TunPump(tun, "10.0.0.0/30", {
            seen.set(Thread.currentThread()); inCallback.countDown(); Thread.sleep(300)
        })
        // A new thread inherits the creator's daemon flag, and PIT's test thread may itself be a
        // daemon, which would hide a missing setDaemon(true): start from an explicit non-daemon thread.
        val starter = Thread { p.start() }.apply { isDaemon = false }
        starter.start()
        starter.join()
        tun.incoming.put(ipv4("93.184.216.34", "10.0.0.1"))
        assertTrue(inCallback.await(5, TimeUnit.SECONDS))
        assertTrue(seen.get().isDaemon)
        p.close()
        assertFalse("close() must return only after the reader stopped", seen.get().isAlive)
    }

    @Test
    fun closeWithoutStartIsHarmless() {
        val tun = FakeTun()
        TunPump(tun, "10.0.0.0/30", {}).close()
        assertTrue(tun.closed)
    }

    @Test
    fun ipv6FromTheDesktopGetsAnIcmpv6NoRouteBackAndNeverReachesTheKernel() {
        val tun = FakeTun(); val out = mutableListOf<ByteArray>(); val p = pump(tun, out)
        val src = ByteArray(16).also { it[0] = 0xfd.toByte(); it[15] = 1 }
        val dst = ByteArray(16).also { it[0] = 0x20; it[1] = 0x01; it[15] = 9 }
        val pkt = Ipv6Builder.udp(src, 5000, dst, 53, ByteArray(10), 0, 10)
        assertFalse(p.fromDesktop(pkt))
        assertEquals(0, tun.written.size)
        assertEquals(1, p.dropped)
        assertEquals(1, out.size)
        val r = Ipv6Packet.parse(out[0])!!
        assertEquals(Ipv6Proto.ICMPV6, r.protocol)
        assertArrayEquals(src, r.dst)
        assertArrayEquals(dst, r.src)
        assertEquals(1, out[0][40].toInt())            // destination unreachable
        assertEquals(0, out[0][41].toInt())            // no route
        assertArrayEquals(pkt, out[0].copyOfRange(48, 48 + pkt.size))   // quotes the offender
        var s = Ipv6Builder.pseudoSum(r.src, r.dst, Ipv6Proto.ICMPV6, r.payloadLength)
        s = Checksum.sum(out[0], 40, r.payloadLength, s)
        assertEquals(0, Checksum.finish(s))
        // the error itself is never answered (no loops), nor multicast destinations
        assertFalse(p.fromDesktop(out[0]))
        val mc = ByteArray(16).also { it[0] = 0xff.toByte(); it[1] = 2; it[15] = 2 }
        assertFalse(p.fromDesktop(Ipv6Builder.udp(src, 1, mc, 1, ByteArray(1), 0, 1)))
        assertEquals(1, out.size)
        p.close()
    }

    @Test
    fun withASubnet6TheDesktopsIpv6InsideItReachesTheKernelAndOthersAreRefused() {
        val tun = FakeTun(); val out = mutableListOf<ByteArray>()
        val p = TunPump(tun, "10.0.0.0/30", { out += it }, subnet6 = "fd00:e7:70:1::/64")
        val ours = ByteArray(16).also { it[0] = 0xfd.toByte(); it[2] = 0; it[3] = 0xe7.toByte(); it[5] = 0x70; it[7] = 1; it[15] = 5 }
        val dst = ByteArray(16).also { it[0] = 0x20; it[1] = 0x01; it[15] = 9 }
        val pkt = Ipv6Builder.udp(ours, 5000, dst, 53, ByteArray(10), 0, 10)
        p.start()
        assertTrue(p.fromDesktop(pkt))
        assertEquals(1, tun.written.size)
        assertArrayEquals(pkt, tun.written[0])
        // spoofed source outside the /64: refused with no-route, never forwarded
        val spoof = ByteArray(16).also { it[0] = 0xfd.toByte(); it[7] = 2 }
        assertFalse(p.fromDesktop(Ipv6Builder.udp(spoof, 1, dst, 1, ByteArray(4), 0, 4)))
        assertEquals(1, out.size)
        // link-local destination is not forwarded; length lie is dropped
        val ll = ByteArray(16).also { it[0] = 0xfe.toByte(); it[1] = 0x80.toByte(); it[15] = 1 }
        assertFalse(p.fromDesktop(Ipv6Builder.udp(ours, 1, ll, 1, ByteArray(4), 0, 4)))
        val lie = pkt.copyOf(); lie[5] = (lie[5] + 1).toByte()
        assertFalse(p.fromDesktop(lie))
        assertEquals(1, tun.written.size)
        p.close()
    }

    @Test
    fun badSubnet6IsRejectedAtConstruction() {
        try { TunPump(FakeTun(), "10.0.0.0/30", {}, subnet6 = "2001:db8::/64"); org.junit.Assert.fail() }
        catch (e: IllegalArgumentException) { /* ok */ }
    }

    private fun v6Pump(out: MutableList<ByteArray> = mutableListOf(), mtu: Int = 1400): Pair<TunPump, FakeTun> {
        val tun = FakeTun()
        return TunPump(tun, "10.0.0.0/30", { out += it }, mtu = mtu, subnet6 = "fd00:e7:70:1::/64") to tun
    }
    private val ours6 = ByteArray(16).also { it[0] = 0xfd.toByte(); it[3] = 0xe7.toByte(); it[5] = 0x70; it[7] = 1; it[15] = 5 }
    private fun v6to(dst: ByteArray, payloadLen: Int = 10) = Ipv6Builder.udp(ours6, 5000, dst, 53, ByteArray(payloadLen), 0, payloadLen)
    private val global6 = ByteArray(16).also { it[0] = 0x20; it[1] = 0x01; it[15] = 9 }

    @Test
    fun v6PacketOfExactlyMtuPlus100IsForwardedAndOneMoreIsNot() {
        val (p, tun) = v6Pump(mtu = 1400)
        p.start()
        // 40 header + 8 udp + payload: payload length > 255 exercises the high length byte
        val max = v6to(global6, 1500 - 48)
        assertEquals(1500, max.size)
        assertTrue(p.fromDesktop(max))
        assertEquals(1, tun.written.size)
        assertFalse(p.fromDesktop(v6to(global6, 1501 - 48)))
        assertEquals(1, tun.written.size)
        p.close()
    }

    @Test
    fun v6HeaderOnlyPacketIsForwardedButTruncatedOnesAreNot() {
        val (p, tun) = v6Pump()
        p.start()
        val hdr = v6to(global6).copyOf(40)
        hdr[4] = 0; hdr[5] = 0                    // payload length 0 = bare 40-byte header
        assertTrue(p.fromDesktop(hdr))
        assertFalse(p.fromDesktop(hdr.copyOf(39)))
        assertEquals(1, tun.written.size)
        p.close()
    }

    @Test
    fun v6PacketWithAWrongVersionNibbleIsRefused() {
        val (p, tun) = v6Pump()
        p.start()
        val bad = v6to(global6); bad[0] = 0x50
        assertFalse(p.fromDesktop(bad))
        assertEquals(0, tun.written.size)
        p.close()
    }

    @Test
    fun v6MulticastIsRefusedButSiteLocalAndNearLinkLocalAreForwarded() {
        val (p, tun) = v6Pump()
        p.start()
        val mc = ByteArray(16).also { it[0] = 0xff.toByte(); it[1] = 0x02; it[15] = 1 }
        assertFalse(p.fromDesktop(v6to(mc)))
        assertEquals(0, tun.written.size)
        val site = ByteArray(16).also { it[0] = 0xfe.toByte(); it[1] = 0xc0.toByte(); it[15] = 1 }   // fec0::, not fe80::/10
        assertTrue(p.fromDesktop(v6to(site)))
        val fe40 = ByteArray(16).also { it[0] = 0xfe.toByte(); it[1] = 0x40; it[15] = 1 }
        assertTrue(p.fromDesktop(v6to(fe40)))
        assertEquals(2, tun.written.size)
        p.close()
    }

    @Test
    fun v6SourceMustMatchEveryByteOfThePrefix() {
        val (p, tun) = v6Pump()
        p.start()
        for (i in 0 until 8) {
            val src = ours6.copyOf(); src[i] = (src[i] + 1).toByte()
            assertFalse("byte $i", p.fromDesktop(Ipv6Builder.udp(src, 1, global6, 1, ByteArray(4), 0, 4)))
        }
        assertEquals(0, tun.written.size)
        p.close()
    }

    @Test
    fun v6IsRefusedWhenThePumpHasNoSubnet6() {
        val tun = FakeTun(); val out = mutableListOf<ByteArray>()
        val p = TunPump(tun, "10.0.0.0/30", { out += it })
        p.start()
        assertFalse(p.fromDesktop(v6to(global6)))
        assertEquals(0, tun.written.size)
        assertEquals(1, out.size)       // ICMPv6 no-route
        p.close()
    }

    @Test
    fun badSubnet6ExplainsWhy() {
        try { TunPump(FakeTun(), "10.0.0.0/30", {}, subnet6 = "2001:db8::/64"); org.junit.Assert.fail() }
        catch (e: IllegalArgumentException) { assertTrue(e.message, e.message!!.contains("ULA /64")) }
    }
}

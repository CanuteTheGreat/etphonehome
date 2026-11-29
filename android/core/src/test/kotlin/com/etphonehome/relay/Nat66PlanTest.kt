package com.etphonehome.relay

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

class Nat66PlanTest {
    private val p = Nat66Plan.Params("etph0", "rmnet_data0", "fd00:e7:70:1::/64")

    @Test
    fun validParamsPass() {
        assertNull(Nat66Plan.validate(p))
        for (s in listOf("fd00:e7:70:1::/64", "fdab:cdef:1234:5678::/64", "fc00:1:2::/64", "fd12:3456::/64"))
            assertNull(s, Nat66Plan.validate(p.copy(subnet6 = s)))
    }

    @Test
    fun eachRejectionSaysWhy() {
        val cases = listOf(
            p.copy(tunInterface = "etph0; id") to "tunInterface",
            p.copy(upstreamInterface = "a b") to "upstreamInterface",
            p.copy(upstreamInterface = "etph0") to "must differ",
            p.copy(subnet6 = "::/0") to "ULA",
            p.copy(subnet6 = "2001:db8:1:2::/64") to "ULA",
            p.copy(subnet6 = "fe80::/64") to "ULA",
            p.copy(subnet6 = "fd00:e7:70:1::/48") to "ULA",
            p.copy(subnet6 = "fd00:e7:70:1::1/64") to "ULA",
            p.copy(subnet6 = "fd00:e7:70:1::/64 -j ACCEPT") to "ULA",
            p.copy(previousForwarding = "2") to "previousForwarding",
        )
        for ((params, word) in cases) {
            val why = Nat66Plan.validate(params)
            assertNotNull("should reject $params", why)
            assertTrue("reason '$why' should mention '$word'", why!!.contains(word))
        }
    }

    @Test
    fun badParamsThrowFromBothPlans() {
        val bad = p.copy(subnet6 = "2001:db8::/64")
        try { Nat66Plan.enable(bad); fail() } catch (_: IllegalArgumentException) {}
        try { Nat66Plan.disable(bad); fail() } catch (_: IllegalArgumentException) {}
    }

    @Test
    fun enablePinsAcceptRaBeforeForwardingAndScopesEveryRule() {
        val lines = Nat66Plan.enable(p).map { it.toString() }
        val ra = lines.indexOfFirst { it.contains("rmnet_data0.accept_ra=2") }
        val fwd = lines.indexOfFirst { it.contains("all.forwarding=1") }
        assertTrue("accept_ra step missing", ra >= 0)
        assertTrue("accept_ra must precede forwarding", ra < fwd)
        assertTrue(lines.contains("ip6tables -w -t nat -A ETPH_NAT6 -s fd00:e7:70:1::/64 -o rmnet_data0 -j MASQUERADE"))
        assertTrue(lines.contains("ip6tables -w -I FORWARD 1 -j ETPH_FWD6"))
        assertTrue(lines.contains("ip -6 rule add to fd00:e7:70:1::/64 lookup main priority 10999"))
        // never touches IPv4 state
        assertTrue(lines.none { it.startsWith("iptables") || it.contains("ip_forward") })
        // every append is scoped to the prefix
        for (l in lines.filter { it.contains(" -A ") }) assertTrue(l, l.contains("fd00:e7:70:1::/64"))
    }

    @Test
    fun accessRaFailureIsNotFatalButForwardingIs() {
        val steps = Nat66Plan.enable(p)
        assertTrue(steps.first { it.toString().contains("accept_ra") }.ignoreFailure)
        assertTrue(!steps.first { it.toString().contains("all.forwarding=1") }.ignoreFailure)
    }

    @Test
    fun enableStartsWithTheTeardownAndDisableRestoresForwarding() {
        val en = Nat66Plan.enable(p)
        val dis = Nat66Plan.disable(p)
        assertEquals(dis, en.take(dis.size))
        assertTrue(dis.all { it.ignoreFailure })
        assertEquals("sysctl -w net.ipv6.conf.all.forwarding=0", dis.last().toString())
        assertEquals("sysctl -w net.ipv6.conf.all.forwarding=1",
            Nat66Plan.disable(p.copy(previousForwarding = "1")).last().toString())
    }

    @Test
    fun chainNamesDifferFromTheIpv4Ones() {
        assertTrue(Nat66Plan.NAT_CHAIN != KernelNatPlan.NAT_CHAIN)
        assertTrue(Nat66Plan.FWD_CHAIN != KernelNatPlan.FWD_CHAIN)
    }

    @Test fun tunAddressIsTheFirstHostOfThePrefix() {
        assertEquals("fd00:e7:70:1::2", Nat66Plan.phoneAddress("fd00:e7:70:1::/64"))
        assertEquals(listOf("ip", "-6", "addr", "replace", "fd00:e7:70:1::2/64", "dev", "etph0", "nodad"),
            Nat66Plan.addressSteps(p).single().argv)
    }

    @Test
    fun disableSweepsStaleJumpsInTheNatTableAndInTheFilterTable() {
        val sweeps = Nat66Plan.disable(p).filter { it.argv.firstOrNull() == "sh" && it.argv.last().contains("ip6tables") && it.argv.last().contains(" -S ") }
        assertEquals(3, sweeps.size)
        val nat = sweeps[0].argv.last()
        val filter = sweeps[1].argv.last()
        assertTrue(nat, nat.startsWith("ip6tables -w -t nat -S POSTROUTING ") && nat.contains("ip6tables -w -t nat -D \$r") && nat.contains("-j ETPH_NAT6"))
        assertTrue(filter, filter.startsWith("ip6tables -w -S FORWARD ") && filter.contains("ip6tables -w -D \$r") && filter.contains("-j ETPH_FWD6"))
        assertFalse(filter, filter.contains("-t "))
        val mangle = sweeps[2].argv.last()
        assertTrue(mangle, mangle.startsWith("ip6tables -w -t mangle -S FORWARD ") && mangle.contains("ip6tables -w -t mangle -D \$r") && mangle.contains("-j ETPH_MSS6"))
        assertTrue(sweeps.all { it.ignoreFailure })
    }

    @Test
    fun tcpMssIsClampedBothWaysScopedToThePrefixAndIsBestEffort() {
        val en = Nat66Plan.enable(p)
        val lines = en.map { it.toString() }
        val out = "ip6tables -w -t mangle -A ETPH_MSS6 -s fd00:e7:70:1::/64 -i etph0 -o rmnet_data0 -p tcp --tcp-flags SYN,RST SYN -j TCPMSS --clamp-mss-to-pmtu"
        val back = "ip6tables -w -t mangle -A ETPH_MSS6 -d fd00:e7:70:1::/64 -i rmnet_data0 -o etph0 -p tcp --tcp-flags SYN,RST SYN -j TCPMSS --clamp-mss-to-pmtu"
        assertTrue(lines.contains(out) && lines.contains(back))
        val mss = en.drop(Nat66Plan.disable(p).size).filter { it.toString().contains("mangle") }
        assertEquals(4, mss.size)
        assertTrue("a kernel without TCPMSS must not abort root mode", mss.all { it.ignoreFailure })
        assertTrue(lines.indexOf("ip6tables -w -t mangle -N ETPH_MSS6") < lines.indexOf(out))
        assertTrue(lines.indexOf(back) < lines.indexOf("ip6tables -w -t mangle -I FORWARD 1 -j ETPH_MSS6"))
        val dis = Nat66Plan.disable(p).map { it.toString() }
        assertTrue(dis.indexOf("ip6tables -w -t mangle -D FORWARD -j ETPH_MSS6") < dis.indexOf("ip6tables -w -t mangle -F ETPH_MSS6"))
        assertTrue(dis.indexOf("ip6tables -w -t mangle -F ETPH_MSS6") < dis.indexOf("ip6tables -w -t mangle -X ETPH_MSS6"))
        // the IPv4 plan's chain is untouched
        assertTrue(lines.none { it.contains("ETPH_MSS ") || it.endsWith("ETPH_MSS") })
    }
}

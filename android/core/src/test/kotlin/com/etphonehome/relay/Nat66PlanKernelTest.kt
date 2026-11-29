package com.etphonehome.relay

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Assume.assumeTrue
import org.junit.Test
import java.util.concurrent.TimeUnit

/**
 * Root mode IPv6, real-kernel check: the counterpart of [KernelNatPlanKernelTest] for [Nat66Plan]. Runs
 * the plan's exact commands in a throw-away network namespace (`unshare -rn`, no effect on the host) and
 * reads the kernel's state back: ip6tables accepts the argv, the tun gets its ::2 address, upstream
 * accept_ra is pinned to 2 before forwarding goes on, and [Nat66Plan.disable] leaves nothing behind and
 * restores the previous forwarding value.
 *
 * Skipped where the host has no unprivileged namespaces/ip6tables, unless ETPH_KERNEL_E2E_REQUIRED=1.
 */
class Nat66PlanKernelTest {
    private val p = Nat66Plan.Params("etph0", "up0", "fd65:7470:6800::/64", previousForwarding = "0")

    private fun q(s: String) = "'" + s.replace("'", "'\\''") + "'"

    private fun cmd(step: KernelNatPlan.Step) =
        step.argv.joinToString(" ") { q(it) } + if (step.ignoreFailure) " || true" else ""

    private fun run(script: String): Pair<Int, String> {
        val pr = ProcessBuilder("unshare", "-rn", "sh", "-c", script).redirectErrorStream(true).start()
        val out = pr.inputStream.bufferedReader().readText()
        if (!pr.waitFor(60, TimeUnit.SECONDS)) { pr.destroyForcibly(); fail("timed out:\n$out") }
        return pr.exitValue() to out
    }

    private fun available(): String? {
        val (rc, out) = try { run("ip link add probe0 type dummy && ip6tables -w -t nat -S && ip6tables -w -S") }
        catch (e: Exception) { return "cannot start unshare: $e" }
        return if (rc == 0) null else "no usable netns/ip6tables here: ${out.trim().take(300)}"
    }

    @Test
    fun planIsAcceptedByARealKernelAndTearsDownCompletely() {
        val why = available()
        if (System.getenv("ETPH_KERNEL_E2E_REQUIRED") == "1") assertTrue("required but unavailable: $why", why == null)
        else assumeTrue(why, why == null)

        val setup = "set -e\nip link set lo up\n" +
            "ip link add up0 type dummy\nip link set up0 up\n" +
            "ip link add etph0 type dummy\nip link set etph0 up\n"
        val address = Nat66Plan.addressSteps(p).joinToString("\n") { cmd(it) }
        val enable = Nat66Plan.enable(p).joinToString("\n") { cmd(it) }
        val disable = Nat66Plan.disable(p).joinToString("\n") { cmd(it) }
        val dump = "echo '== state'; ip6tables -w -t nat -S; ip6tables -w -t mangle -S; ip6tables -w -S; ip -6 rule show; ip -6 addr show dev etph0; " +
            "echo \"fwd=\$(cat /proc/sys/net/ipv6/conf/all/forwarding)\"; " +
            "echo \"ra=\$(cat /proc/sys/net/ipv6/conf/up0/accept_ra)\""
        // address, enable twice (a crashed earlier run must not break the next), dump, disable, dump again.
        val (rc, out) = run("$setup$address\n$enable\n$enable\n$dump\n$disable\necho '== after'\n$dump\n")
        assertEquals(out, 0, rc)
        val (during, after) = out.substringAfter("== state").split("== after").let { it[0] to it[1] }

        assertTrue(during, "fd65:7470:6800::2/64" in during)
        assertTrue(during, "-A FORWARD -j ETPH_FWD6" in during)
        assertTrue(during, "-j ETPH_NAT6" in during)
        // ip6tables prints match options in a version-dependent order, so compare token sets.
        val masq = during.lines().firstOrNull { it.startsWith("-A ETPH_NAT6 ") }
        assertTrue(during, masq != null)
        assertEquals(during, setOf("-A", "ETPH_NAT6", "-s", "fd65:7470:6800::/64", "-o", "up0", "-j", "MASQUERADE"), masq!!.trim().split(" ").toSet())
        val egress = during.lines().firstOrNull { it.startsWith("-A ETPH_FWD6 ") && "-i etph0" in it }
        assertTrue(during, egress != null)
        assertEquals(during, setOf("-A", "ETPH_FWD6", "-i", "etph0", "-o", "up0", "-s", "fd65:7470:6800::/64", "-j", "ACCEPT"), egress!!.trim().split(" ").toSet())
        assertTrue(during, "--ctstate RELATED,ESTABLISHED -j ACCEPT" in during)
        assertTrue(during, "to fd65:7470:6800::/64 lookup main" in during)
        // MSS clamp is best effort (needs xt_TCPMSS): if the kernel took the chain, the jump and both rules are there
        if ("-N ETPH_MSS6" in during) {
            assertEquals(during, 1, Regex("-A FORWARD -j ETPH_MSS6").findAll(during).count())
            assertTrue(during, during.lines().count { it.startsWith("-A ETPH_MSS6 ") && "TCPMSS" in it } in setOf(0, 2))
        }
        assertTrue(during, "fwd=1" in during)
        assertTrue(during, "ra=2" in during)
        // the second enable replaced the first: exactly one jump into each chain and one policy rule
        assertEquals(during, 1, Regex("-A FORWARD -j ETPH_FWD6").findAll(during).count())
        assertEquals(during, 1, Regex("-A POSTROUTING .*-j ETPH_NAT6").findAll(during).count())
        assertEquals(during, 1, Regex("to fd65:7470:6800::/64 lookup main").findAll(during).count())

        assertFalse(after, "ETPH_" in after)
        assertFalse(after, "to fd65:7470:6800::/64 lookup main" in after)
        assertTrue(after, "fwd=0" in after)
    }
}

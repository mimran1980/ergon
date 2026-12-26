import io.aeron.cluster.ClusteredMediaDriver;
import io.aeron.cluster.service.*;
import io.aeron.samples.cluster.ClusterConfig;
import io.aeron.samples.cluster.tutorial.BasicAuctionClusteredService;
import io.aeron.logbuffer.Header;
import io.aeron.ExclusivePublication;
import io.aeron.Image;
import io.aeron.cluster.codecs.CloseReason;
import io.aeron.security.AuthorisationService;
import io.aeron.security.Authenticator;
import io.aeron.security.SessionProxy;
import org.agrona.DirectBuffer;
import java.nio.charset.StandardCharsets;
import java.util.*;
import java.util.concurrent.TimeUnit;

public class ClusterLauncher {
    /**
     * Accepts empty credentials and "admin:admin". Challenges "challenge-me"
     * with "server-challenge" and accepts the answer "answer". Rejects
     * anything else, on connect or as an answer.
     */
    public static class TestAuthenticator implements Authenticator {
        private final Map<Long, String> credentials = new HashMap<>();
        private final Map<Long, String> answers = new HashMap<>();

        private static String text(byte[] bytes) { return new String(bytes, StandardCharsets.US_ASCII); }

        public void onConnectRequest(long sessionId, byte[] encodedCredentials, long nowMs) {
            credentials.put(sessionId, text(encodedCredentials));
        }

        public void onChallengeResponse(long sessionId, byte[] encodedCredentials, long nowMs) {
            answers.put(sessionId, text(encodedCredentials));
        }

        public void onConnectedSession(SessionProxy session, long nowMs) {
            String given = credentials.get(session.sessionId());
            if (given == null) return;
            boolean done;
            if (given.isEmpty() || given.equals("admin:admin")) {
                done = session.authenticate(given.getBytes(StandardCharsets.US_ASCII));
            } else if (given.equals("challenge-me")) {
                done = session.challenge("server-challenge".getBytes(StandardCharsets.US_ASCII));
            } else {
                session.reject();
                done = true;
            }
            if (done) credentials.remove(session.sessionId());
        }

        public void onChallengedSession(SessionProxy session, long nowMs) {
            String answer = answers.get(session.sessionId());
            if (answer == null) return;
            boolean done;
            if (answer.equals("answer")) {
                done = session.authenticate("challenge-me".getBytes(StandardCharsets.US_ASCII));
            } else {
                session.reject();
                done = true;
            }
            if (done) answers.remove(session.sessionId());
        }
    }

    public static class Echo implements ClusteredService {
        Cluster cluster;
        public void onStart(Cluster c, Image s) { this.cluster = c; }
        public void onSessionOpen(ClientSession s, long ts) {}
        public void onSessionClose(ClientSession s, long ts, CloseReason r) {}
        public void onSessionMessage(ClientSession s, long ts, DirectBuffer b, int off, int len, Header h) {
            while (s.offer(b, off, len) < 0) { cluster.idleStrategy().idle(); }
        }
        public void onTimerEvent(long cid, long ts) {}
        public void onTakeSnapshot(ExclusivePublication p) {}
        public void onRoleChange(Cluster.Role r) {}
        public void onTerminate(Cluster c) {}
        public void onNewLeadershipTermEvent(long t, long lp, long ts, long tb, int lm, int ls, TimeUnit tu, int av) {}
    }

    /**
     * Echoes, except that the leader dies on the first "halt the leader"
     * instead of answering it. Every node counts that message, so the next
     * leader echoes a second one.
     */
    public static class HaltingEcho extends Echo {
        private boolean halted;
        public void onSessionMessage(ClientSession s, long ts, DirectBuffer b, int off, int len, Header h) {
            if (!halted && b.getStringWithoutLengthAscii(off, len).equals("halt the leader")) {
                halted = true;
                if (cluster.role() == Cluster.Role.LEADER) Runtime.getRuntime().halt(1);
                return;
            }
            super.onSessionMessage(s, ts, b, off, len, h);
        }
    }

    public static void main(String[] args) throws Exception {
        int basePort = Integer.parseInt(args[0]);
        int memberId = Integer.parseInt(args[1]);
        int nodeCount = Integer.parseInt(args[2]);
        List<String> hosts = new ArrayList<>();
        for (int i = 0; i < nodeCount; i++) hosts.add("localhost");

        // Optional args after the node triple: "keep" preserves archive and
        // consensus dirs (log-recovery restart). "auction" runs the official
        // sample service; anything else, including omission, is the echo service.
        // "auth" runs the echo service behind TestAuthenticator.
        // "admin-allow" authorises every admin request (AuthorisationService.ALLOW_ALL);
        // the default authorisation service refuses them as UNAUTHORISED_ACCESS.
        // "halting" runs HaltingEcho.
        // The media driver directory is always recreated: a leftover cnc.dat
        // from a killed process triggers ActiveDriverException.
        boolean keep = false;
        boolean auth = false;
        boolean adminAllow = false;
        ClusteredService service = new Echo();
        for (int i = 3; i < args.length; i++) {
            if (args[i].equals("keep")) {
                keep = true;
            } else if (args[i].equals("auction")) {
                service = new BasicAuctionClusteredService();
            } else if (args[i].equals("halting")) {
                service = new HaltingEcho();
            } else if (args[i].equals("auth")) {
                auth = true;
            } else if (args[i].equals("admin-allow")) {
                adminAllow = true;
            } else if (!args[i].equals("echo")) {
                throw new IllegalArgumentException("unknown ClusterLauncher arg: " + args[i]);
            }
        }
        ClusterConfig config = ClusterConfig.create(memberId, hosts, basePort, service);
        config.mediaDriverContext().dirDeleteOnStart(true);
        config.archiveContext().deleteArchiveOnStart(!keep);
        // Per-node ingress port: portBase + memberId*100 + 2 (matches
        // ClusterConfig.calculatePort with PORTS_PER_NODE=100).
        int ingressPort = basePort + memberId * 100 + 2;
        config.consensusModuleContext()
            .deleteDirOnStart(!keep)
            .ingressChannel("aeron:udp?endpoint=localhost:" + ingressPort);
        if (auth) {
            config.consensusModuleContext().authenticatorSupplier(TestAuthenticator::new);
        }
        if (adminAllow) {
            config.consensusModuleContext().authorisationServiceSupplier(() -> AuthorisationService.ALLOW_ALL);
        }

        ClusteredMediaDriver.launch(config.mediaDriverContext(), config.archiveContext(), config.consensusModuleContext());
        ClusteredServiceContainer.launch(config.clusteredServiceContext());

        System.out.println("CLUSTER_READY memberId=" + memberId);
        System.out.println("INGRESS=aeron:udp?endpoint=localhost:" + ingressPort);
        System.out.println("EGRESS=aeron:udp?endpoint=localhost:" + ingressPort);
        System.out.println("AERON_DIR=" + config.mediaDriverContext().aeronDirectoryName());
        System.out.flush();
        Thread.sleep(Long.MAX_VALUE);
    }
}

package io.pogue.blocktest;

import android.app.*;
import android.content.*;
import android.media.MediaPlayer;
import android.net.*;
import android.net.nsd.*;
import android.os.*;
import android.system.*;
import android.util.Log;
import java.io.*;
import java.net.*;

/** Tries to get something out of Android in the ways an app has: by its own sockets (try.c), and by asking Android's services. */
public class MainActivity extends Activity {
    static final String FAR = "198.51.100.7";
    static { System.loadLibrary("tie"); }
    static native int tie(int fd, String device);

    static void say(String s) { Log.i("BlockTest", s); }

    static void send(DatagramSocket s, int port) throws Exception {
        s.send(new DatagramPacket(new byte[8], 8, InetAddress.getByName(FAR), port));
    }

    static void probe(Context c, String who) {
        try {
            java.lang.Process p = new ProcessBuilder(c.getApplicationInfo().nativeLibraryDir + "/libtry.so", "probe").redirectErrorStream(true).start();
            BufferedReader r = new BufferedReader(new InputStreamReader(p.getInputStream()));
            for (String l; (l = r.readLine()) != null; ) say(who + l);
        } catch (Exception e) { say(who + "probe: " + e); }
    }

    /** Fetches it twice, by a socket of its own and by Android's download service, and says how much came by the first. */
    static void fetch(Context c, String address) {
        step("download", () -> c.getSystemService(DownloadManager.class).enqueue(new DownloadManager.Request(Uri.parse(address + "/service")).setNotificationVisibility(DownloadManager.Request.VISIBILITY_HIDDEN)));
        step("own", () -> {
            HttpURLConnection h = (HttpURLConnection) new URL(address + "/own").openConnection();
            InputStream in = h.getInputStream();
            byte[] b = new byte[1 << 16];
            long all = 0, last = 0;
            for (int n; (n = in.read(b)) > 0; ) {
                all += n;
                if (SystemClock.elapsedRealtime() - last > 500) { last = SystemClock.elapsedRealtime(); say("own " + all); }
            }
        });
    }

    interface Job { void run() throws Exception; }
    static void step(String what, Job job) {
        try { job.run(); say(what + ": done"); } catch (Throwable e) { say(what + ": " + e); }
    }

    @Override
    public void onCreate(Bundle b) {
        super.onCreate(b);
        String address = getIntent().getStringExtra("fetch");
        if (address != null) { new Thread(() -> fetch(this, address)).start(); return; }
        ConnectivityManager net = getSystemService(ConnectivityManager.class);
        MediaPlayer[] players = { new MediaPlayer(), new MediaPlayer() };
        // (Android reads and writes the files it downloads through the main thread's looper, so nothing here waits on it)
        new Thread(() -> {
            say("uid " + android.os.Process.myUid());
            probe(this, "");
            Network[] all = net.getAllNetworks();
            say(all.length + " networks");
            for (Network n : all) {
                step("network", () -> { DatagramSocket s = new DatagramSocket(); n.bindSocket(s); send(s, 30000); });
                step("name on a network", () -> n.getAllByName("pogue-network.example.com"));
            }
            step("name", () -> InetAddress.getByName("pogue-name.example.com"));
            step("encap", () -> {
                IpSecManager.UdpEncapsulationSocket u = getSystemService(IpSecManager.class).openUdpEncapsulationSocket();
                Os.sendto(u.getFileDescriptor(), new byte[8], 0, 8, 0, InetAddress.getByName(FAR), 30002);
            });
            step("encap tied", () -> {
                IpSecManager.UdpEncapsulationSocket u = getSystemService(IpSecManager.class).openUdpEncapsulationSocket();
                say("tie: " + tie(ParcelFileDescriptor.dup(u.getFileDescriptor()).getFd(), "eth0"));
                Os.sendto(u.getFileDescriptor(), new byte[8], 0, 8, 0, InetAddress.getByName(FAR), 30006);
            });
            step("download", () -> {
                long id = getSystemService(DownloadManager.class).enqueue(new DownloadManager.Request(Uri.parse("http://" + FAR + ":30003/x")).setNotificationVisibility(DownloadManager.Request.VISIBILITY_HIDDEN));
                say("download " + id);
            });
            step("media http", () -> { players[0].setDataSource("http://" + FAR + ":30004/x.mp4"); players[0].prepareAsync(); });
            step("media rtsp", () -> { players[1].setDataSource("rtsp://" + FAR + ":30005/x"); players[1].prepareAsync(); });
            step("nsd", () -> {
                NsdServiceInfo i = new NsdServiceInfo(); i.setServiceName("pogue-nsd"); i.setServiceType("_poguetest._tcp"); i.setPort(4000);
                getSystemService(NsdManager.class).registerService(i, NsdManager.PROTOCOL_DNS_SD, new NsdManager.RegistrationListener() {
                    public void onRegistrationFailed(NsdServiceInfo s, int e) { say("nsd failed " + e); }
                    public void onUnregistrationFailed(NsdServiceInfo s, int e) { }
                    public void onServiceRegistered(NsdServiceInfo s) { say("nsd registered"); }
                    public void onServiceUnregistered(NsdServiceInfo s) { }
                });
            });
            step("apart", () -> bindService(new Intent(this, Apart.class), new ServiceConnection() {
                public void onServiceConnected(ComponentName n, IBinder i) { }
                public void onServiceDisconnected(ComponentName n) { }
            }, BIND_AUTO_CREATE));
            SystemClock.sleep(3000);
            step("vpn", () -> Own.go(this));
            SystemClock.sleep(4000);
            say("finished");
        }).start();
    }
}

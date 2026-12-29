package io.pogue.lantest;

import android.app.Activity;
import android.net.wifi.WifiManager;
import android.os.Bundle;
import android.util.Log;
import java.io.File;
import java.io.FileWriter;
import java.net.*;
import java.util.*;

/** Looks for the same game nearby in the ways games do, and writes down who answers and how. */
public class MainActivity extends Activity {
    static final int FIND = 47777, TALK = 47778;
    static final Set<String> said = Collections.synchronizedSet(new HashSet<>());

    static void once(String what) {
        if (said.add(what)) Log.i("LanTest", what);
    }

    static Set<InetAddress> own() throws Exception {
        Set<InetAddress> all = new HashSet<>();
        for (NetworkInterface i : Collections.list(NetworkInterface.getNetworkInterfaces())) all.addAll(Collections.list(i.getInetAddresses()));
        return all;
    }

    interface Job { void run() throws Exception; }

    static void forever(Job job) {
        new Thread(() -> {
            while (true) {
                try { job.run(); } catch (Exception e) { }
                try { Thread.sleep(500); } catch (InterruptedException e) { return; }
            }
        }).start();
    }

    @Override
    public void onCreate(Bundle b) {
        super.onCreate(b);
        WifiManager.MulticastLock lock = ((WifiManager) getApplicationContext().getSystemService(WIFI_SERVICE)).createMulticastLock("lan");
        lock.acquire();
        // (a save, for the test of installing over it)
        try (FileWriter f = new FileWriter(new File(getFilesDir(), "save"), true)) { f.write("x"); } catch (Exception e) { }
        try {
            InetAddress group = InetAddress.getByName("239.1.2.3"), all = InetAddress.getByName("255.255.255.255");
            forever(() -> { // asks
                Map<InetAddress, String> to = new HashMap<>();
                to.put(all, "all");
                to.put(group, "group");
                for (NetworkInterface i : Collections.list(NetworkInterface.getNetworkInterfaces()))
                    for (InterfaceAddress a : i.getInterfaceAddresses()) if (a.getBroadcast() != null) to.put(a.getBroadcast(), "subnet");
                for (Map.Entry<InetAddress, String> t : to.entrySet()) {
                    try (DatagramSocket s = new DatagramSocket()) {
                        s.setBroadcast(true);
                        byte[] m = t.getValue().getBytes();
                        s.send(new DatagramPacket(m, m.length, t.getKey(), FIND));
                    } catch (Exception e) { }
                }
            });
            forever(() -> { // hears, and connects to who asked
                try (MulticastSocket s = new MulticastSocket(FIND)) {
                    s.setSoTimeout(5000); // (joins again: the cable can come later)
                    s.joinGroup(group);
                    while (true) {
                        DatagramPacket p = new DatagramPacket(new byte[99], 99);
                        s.receive(p);
                        if (own().contains(p.getAddress())) continue;
                        once("heard " + new String(p.getData(), 0, p.getLength()));
                        try (Socket c = new Socket()) {
                            c.connect(new InetSocketAddress(p.getAddress(), TALK), 1000);
                            c.getOutputStream().write('?');
                            if (c.getInputStream().read() == '!') once("talked");
                        }
                    }
                }
            });
            ServerSocket server = new ServerSocket(TALK);
            forever(() -> {
                try (Socket c = server.accept()) {
                    if (c.getInputStream().read() == '?') c.getOutputStream().write('!');
                }
            });
        } catch (Exception e) { Log.i("LanTest", "failed: " + e); }
    }
}

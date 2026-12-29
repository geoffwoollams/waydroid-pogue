package io.pogue.blocktest;

import android.net.VpnService;
import android.os.ParcelFileDescriptor;
import android.system.Os;
import java.io.FileInputStream;
import java.net.*;

/** The app's own VPN: sends what is written into it, and what its own socket says outside of it. */
public class Own extends VpnService {
    static void go(MainActivity m) {
        MainActivity.say("vpn asks: " + (prepare(m) == null ? "allowed already" : "the player would have to allow it"));
        m.startService(new android.content.Intent(m, Own.class));
    }

    @Override
    public int onStartCommand(android.content.Intent i, int flags, int id) {
        new Thread(() -> {
            try {
                ParcelFileDescriptor tun = new Builder().addAddress("10.88.0.2", 24).addRoute("0.0.0.0", 0).setSession("test").establish();
                MainActivity.say("vpn: " + (tun == null ? "refused" : "there"));
                if (tun == null) return;
                DatagramSocket s = new DatagramSocket();
                MainActivity.say("vpn protect: " + protect(s));
                MainActivity.send(s, 30001);
                Thread.sleep(1000);
                tun.close();
            } catch (Exception e) { MainActivity.say("vpn: " + e); }
        }).start();
        return START_NOT_STICKY;
    }
}

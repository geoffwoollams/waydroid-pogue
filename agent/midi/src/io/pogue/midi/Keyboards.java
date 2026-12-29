package io.pogue.midi;

import android.content.Context;
import android.media.midi.MidiDeviceInfo;
import android.media.midi.MidiDeviceStatus;
import android.media.midi.MidiManager;
import android.media.midi.MidiReceiver;
import android.net.LocalSocket;
import android.net.LocalSocketAddress;
import android.os.Bundle;
import android.os.Looper;
import android.system.ErrnoException;
import android.system.Os;
import android.system.OsConstants;
import android.system.StructPollfd;
import android.util.Log;

import java.io.ByteArrayOutputStream;
import java.io.Closeable;
import java.io.FileDescriptor;
import java.io.IOException;
import java.io.InputStream;
import java.lang.reflect.Method;
import java.lang.reflect.Proxy;
import java.nio.charset.StandardCharsets;
import java.util.ArrayDeque;
import java.util.HashMap;
import java.util.Map;
import java.util.concurrent.DelayQueue;
import java.util.concurrent.Delayed;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicLong;

/**
 * Tells Android of the computer's MIDI keyboards. init runs it as the system user, with app_process.
 *
 * The computer's side (src/midi.rs) says which there are, and opens one when a game does: only then, since a program that
 * has it open keeps all others from it. The files come through the socket.
 */
public class Keyboards {
    private static final String TAG = "PogueMidi";
    private static final String SOCKET = "/dev/pads/midi";

    private static MidiManager midi;
    private static LocalSocket socket;

    public static void main(String[] args) throws Exception {
        Looper.prepareMainLooper();
        Class<?> threads = Class.forName("android.app.ActivityThread");
        Object thread = threads.getMethod("systemMain").invoke(null);
        Context context = (Context) threads.getMethod("getSystemContext").invoke(thread);
        midi = (MidiManager) context.getSystemService(Context.MIDI_SERVICE);
        socket = new LocalSocket();
        socket.connect(new LocalSocketAddress(SOCKET, LocalSocketAddress.Namespace.FILESYSTEM));
        new Thread(() -> {
            try {
                listen();
            } catch (Exception e) {
                Log.e(TAG, "stopped", e);
            }
            System.exit(0);
        }).start();
        Looper.loop();
    }

    /**
     * What the computer says, a line each: "+ID INPUTS OUTPUTS NAME" of a new one (inputs: what it plays, outputs: what it is
     * played), "-ID" when it is gone, "=ID" with the files of one that was asked for, its inputs' first, or "!ID" when it is in use.
     */
    private static void listen() throws Exception {
        Map<String, Keyboard> all = new HashMap<>();
        ArrayDeque<FileDescriptor> files = new ArrayDeque<>();
        InputStream in = socket.getInputStream();
        ByteArrayOutputStream line = new ByteArrayOutputStream();
        byte[] buffer = new byte[1024];
        int n;
        while ((n = in.read(buffer)) > 0) {
            FileDescriptor[] came = socket.getAncillaryFileDescriptors();
            if (came != null) {
                for (FileDescriptor f : came) {
                    files.add(f);
                }
            }
            for (int i = 0; i < n; i++) {
                if (buffer[i] != '\n') {
                    line.write(buffer[i]);
                    continue;
                }
                String text = new String(line.toByteArray(), StandardCharsets.UTF_8);
                line.reset();
                String[] words = text.substring(1).split(" ", 4);
                Keyboard k = all.get(words[0]);
                switch (text.charAt(0)) {
                    case '+':
                        all.put(words[0], new Keyboard(words[0], Integer.parseInt(words[1]), Integer.parseInt(words[2]), words[3]));
                        break;
                    case '-':
                        all.remove(words[0]);
                        k.gone();
                        break;
                    case '=':
                        FileDescriptor[] its = new FileDescriptor[k.inputs + k.outputs];
                        for (int f = 0; f < its.length; f++) {
                            its[f] = files.remove();
                        }
                        k.opened(its);
                        break;
                    case '!':
                        k.busy();
                        break;
                }
            }
        }
    }

    private static void ask(String id) {
        try {
            synchronized (socket) {
                socket.getOutputStream().write((id + "\n").getBytes(StandardCharsets.UTF_8));
            }
        } catch (IOException e) {
            Log.w(TAG, "asking for " + id, e);
        }
    }

    private static class Keyboard {
        final String id;
        final int inputs;
        final int outputs;
        private final Player[] players;
        private final MidiReceiver[] games;
        private final Closeable server;
        /** Whether a game has it open. */
        private boolean wanted;
        private boolean asked;
        private boolean gone;
        private Open open;

        Keyboard(String id, int inputs, int outputs, String name) throws Exception {
            this.id = id;
            this.inputs = inputs;
            this.outputs = outputs;
            players = new Player[outputs];
            for (int i = 0; i < outputs; i++) {
                players[i] = new Player();
            }
            Bundle about = new Bundle();
            about.putString(MidiDeviceInfo.PROPERTY_NAME, name);
            about.putString(MidiDeviceInfo.PROPERTY_PRODUCT, name);
            about.putString(MidiDeviceInfo.PROPERTY_MANUFACTURER, "");
            // What Android itself uses for USB keyboards isn't open to apps, so the SDK doesn't have it.
            Class<?> callback = Class.forName("android.media.midi.MidiDeviceServer$Callback");
            Object told = Proxy.newProxyInstance(callback.getClassLoader(), new Class<?>[] {callback}, (proxy, method, args) -> {
                switch (method.getName()) {
                    case "onDeviceStatusChanged":
                        status((MidiDeviceStatus) args[1]);
                        return null;
                    case "equals":
                        return proxy == args[0];
                    case "hashCode":
                        return System.identityHashCode(proxy);
                    case "toString":
                        return "Keyboard " + id;
                    default:
                        return null;
                }
            });
            Method create = null;
            for (Method m : MidiManager.class.getMethods()) {
                if (m.getName().equals("createDeviceServer")) {
                    create = m;
                }
            }
            // (its "input ports" are what it is played)
            Object made = create.invoke(midi, players, inputs, null, null, about, MidiDeviceInfo.TYPE_USB, MidiDeviceInfo.PROTOCOL_UNKNOWN, told);
            if (made == null) {
                throw new IOException("Android did not take " + name);
            }
            server = (Closeable) made;
            games = (MidiReceiver[]) made.getClass().getMethod("getOutputPortReceivers").invoke(made);
            Log.i(TAG, id + ": " + name);
        }

        private synchronized void status(MidiDeviceStatus s) {
            wanted = false;
            for (int i = 0; i < outputs; i++) {
                wanted |= s.isInputPortOpen(i);
            }
            for (int i = 0; i < inputs; i++) {
                wanted |= s.getOutputPortOpenCount(i) > 0;
            }
            if (!wanted) {
                close();
            } else if (open == null && !asked && !gone) {
                asked = true;
                ask(id);
            }
        }

        synchronized void opened(FileDescriptor[] files) throws ErrnoException {
            asked = false;
            Open o = new Open(files);
            if (!wanted || gone) {
                o.close();
                return;
            }
            Log.i(TAG, id + " is open");
            open = o;
            for (int i = 0; i < inputs; i++) {
                int port = i;
                o.start(() -> read(o, files[port], games[port]));
            }
            for (int i = 0; i < outputs; i++) {
                int port = i;
                o.start(() -> players[port].play(files[inputs + port]));
            }
        }

        /** Another program has it: tried again for as long as the game wants it. */
        void busy() {
            Thread t = new Thread(() -> {
                try {
                    Thread.sleep(1000);
                } catch (InterruptedException e) {
                    return;
                }
                synchronized (this) {
                    asked = wanted && !gone;
                    if (asked) {
                        ask(id);
                    }
                }
            });
            t.start();
        }

        void gone() throws IOException {
            synchronized (this) {
                gone = true;
                close();
            }
            server.close();
            Log.i(TAG, id + " is gone");
        }

        private void close() {
            if (open != null) {
                open.close();
                open = null;
                Log.i(TAG, id + " is closed");
            }
        }
    }

    /** What it plays, to the games. */
    private static void read(Open open, FileDescriptor from, MidiReceiver to) throws Exception {
        StructPollfd keys = new StructPollfd();
        keys.fd = from;
        keys.events = (short) OsConstants.POLLIN;
        StructPollfd end = new StructPollfd();
        end.fd = open.end[0];
        end.events = (short) OsConstants.POLLIN;
        // (Android's packets hold about twice that)
        byte[] buffer = new byte[512];
        while (true) {
            Os.poll(new StructPollfd[] {keys, end}, -1);
            if (end.revents != 0) {
                return;
            }
            int n = Os.read(from, buffer, 0, buffer.length);
            if (n <= 0) {
                return;
            }
            try {
                to.send(buffer, 0, n, System.nanoTime());
            } catch (IOException e) {
                // A game that went away. Others may have it open too.
            }
        }
    }

    /** The files of one that a game has open. They are closed once no thread uses them any more. */
    private static class Open {
        final FileDescriptor[] end = Os.pipe();
        private final FileDescriptor[] files;
        private final ArrayDeque<Thread> threads = new ArrayDeque<>();

        interface Work {
            void run() throws Exception;
        }

        Open(FileDescriptor[] files) throws ErrnoException {
            this.files = files;
        }

        void start(Work work) {
            Thread t = new Thread(() -> {
                try {
                    work.run();
                } catch (InterruptedException e) {
                    // closed
                } catch (Exception e) {
                    // Pulled out: the computer says so too.
                    Log.i(TAG, "ended: " + e);
                }
            });
            t.setPriority(Thread.MAX_PRIORITY);
            threads.add(t);
            t.start();
        }

        void close() {
            new Thread(() -> {
                try {
                    Os.close(end[1]);
                    for (Thread t : threads) {
                        t.interrupt();
                        t.join();
                    }
                    Os.close(end[0]);
                    for (FileDescriptor f : files) {
                        Os.close(f);
                    }
                } catch (Exception e) {
                    Log.w(TAG, "closing", e);
                }
            }).start();
        }
    }

    /** What games have it play, each at its time. */
    private static class Player extends MidiReceiver {
        private static final AtomicLong COUNT = new AtomicLong();
        private final DelayQueue<Note> notes = new DelayQueue<>();

        private static class Note implements Delayed {
            final byte[] bytes;
            final long at;
            final long number = COUNT.getAndIncrement();

            Note(byte[] bytes, long at) {
                this.bytes = bytes;
                this.at = at;
            }

            @Override
            public long getDelay(TimeUnit unit) {
                return unit.convert(at - System.nanoTime(), TimeUnit.NANOSECONDS);
            }

            @Override
            public int compareTo(Delayed other) {
                Note o = (Note) other;
                return at != o.at ? Long.compare(at, o.at) : Long.compare(number, o.number);
            }
        }

        @Override
        public void onSend(byte[] message, int offset, int count, long timestamp) {
            byte[] bytes = new byte[count];
            System.arraycopy(message, offset, bytes, 0, count);
            // (none, or one in the past: now, but after those that are waiting for the same)
            notes.add(new Note(bytes, Math.max(timestamp, System.nanoTime())));
        }

        @Override
        public void onFlush() {
            notes.clear();
        }

        void play(FileDescriptor to) throws Exception {
            while (true) {
                byte[] bytes = notes.take().bytes;
                for (int at = 0; at < bytes.length; ) {
                    at += Os.write(to, bytes, at, bytes.length - at);
                }
            }
        }
    }
}

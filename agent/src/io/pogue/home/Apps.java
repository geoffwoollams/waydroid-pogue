package io.pogue.home;

import android.content.Context;
import android.content.pm.ApplicationInfo;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.content.res.Resources;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Path;
import android.graphics.drawable.AdaptiveIconDrawable;
import android.graphics.drawable.Drawable;
import android.os.Looper;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.File;
import java.io.FileOutputStream;

/**
 * Prints the installed games as JSON and draws their icons into a folder. Not part of the home
 * app: the host runs it as a program of its own, with app_process.
 *
 * Android does the drawing because most icons are layered drawings, not pictures.
 */
public class Apps {
    private static final int SIZE = 256;

    public static void main(String[] args) throws Exception {
        File icons = new File(args[0]);
        Looper.prepareMainLooper();
        Class<?> threads = Class.forName("android.app.ActivityThread");
        Object thread = threads.getMethod("systemMain").invoke(null);
        Context context = (Context) threads.getMethod("getSystemContext").invoke(thread);
        PackageManager pm = context.getPackageManager();

        JSONArray list = new JSONArray();
        for (PackageInfo p : pm.getInstalledPackages(0)) {
            ApplicationInfo app = p.applicationInfo;
            if ((app.flags & ApplicationInfo.FLAG_SYSTEM) != 0 || pm.getLaunchIntentForPackage(p.packageName) == null) {
                continue;
            }
            JSONObject o = new JSONObject();
            o.put("package", p.packageName);
            o.put("label", app.loadLabel(pm).toString());
            o.put("version", p.versionName == null ? "" : p.versionName);
            o.put("updated", p.lastUpdateTime);
            try (FileOutputStream out = new FileOutputStream(new File(icons, p.packageName + ".png"))) {
                draw(icon(pm, app)).compress(Bitmap.CompressFormat.PNG, 100, out);
                o.put("icon", p.packageName + ".png");
            } catch (Exception | OutOfMemoryError e) {
                o.put("icon", JSONObject.NULL);
            }
            list.put(o);
        }
        System.out.println(list);
        System.out.flush();
        // systemMain left threads running.
        System.exit(0);
    }

    /** The app's icon at the largest size it has. */
    private static Drawable icon(PackageManager pm, ApplicationInfo app) throws Exception {
        if (app.icon != 0) {
            Resources r = pm.getResourcesForApplication(app);
            try {
                Drawable d = r.getDrawableForDensity(app.icon, 640, null);
                if (d != null) {
                    return d;
                }
            } catch (Resources.NotFoundException e) {
                // Android's own way then.
            }
        }
        return app.loadIcon(pm);
    }

    private static Bitmap draw(Drawable d) {
        Bitmap b = Bitmap.createBitmap(SIZE, SIZE, Bitmap.Config.ARGB_8888);
        Canvas c = new Canvas(b);
        if (d instanceof AdaptiveIconDrawable) {
            // Its layers reach past what is shown by a quarter on each side.
            AdaptiveIconDrawable a = (AdaptiveIconDrawable) d;
            Path shape = new Path();
            shape.addRoundRect(0, 0, SIZE, SIZE, SIZE * 0.2f, SIZE * 0.2f, Path.Direction.CW);
            c.clipPath(shape);
            int more = SIZE / 4;
            for (Drawable layer : new Drawable[] {a.getBackground(), a.getForeground()}) {
                if (layer != null) {
                    layer.setBounds(-more, -more, SIZE + more, SIZE + more);
                    layer.draw(c);
                }
            }
        } else {
            d.setBounds(0, 0, SIZE, SIZE);
            d.draw(c);
        }
        return b;
    }
}

/* Plays as Android's sound driver does (four periods of 256 frames, written 1024 at once) and says how much of
 * a processor core that took, in tenths of a percent (about 10, or 250 if it never sleeps), and how many frames it played a second. */
#include <alsa/asoundlib.h>
#include <time.h>

static double seconds(clockid_t clock) {
	struct timespec t;
	clock_gettime(clock, &t);
	return t.tv_sec + t.tv_nsec / 1e9;
}

int main(int argc, char **argv) {
	static short silence[2048];
	int stall = argc > 1 ? atoi(argv[1]) : 0; /* milliseconds, now and then */
	snd_pcm_t *pcm;
	snd_pcm_hw_params_t *p;
	unsigned rate = 48000;
	if (snd_pcm_open(&pcm, "test", SND_PCM_STREAM_PLAYBACK, 0) < 0) return 2;
	snd_pcm_hw_params_malloc(&p);
	snd_pcm_hw_params_any(pcm, p);
	snd_pcm_hw_params_set_access(pcm, p, SND_PCM_ACCESS_RW_INTERLEAVED);
	snd_pcm_hw_params_set_format(pcm, p, SND_PCM_FORMAT_S16_LE);
	snd_pcm_hw_params_set_rate_near(pcm, p, &rate, 0);
	snd_pcm_hw_params_set_channels(pcm, p, 2);
	snd_pcm_hw_params_set_periods(pcm, p, 4, 0);
	snd_pcm_hw_params_set_buffer_size(pcm, p, 1024);
	if (snd_pcm_hw_params(pcm, p) < 0 || snd_pcm_prepare(pcm) < 0) return 2;
	double start = seconds(CLOCK_MONOTONIC), half = 0, before = 0;
	long frames = 0;
	for (int i = 1; seconds(CLOCK_MONOTONIC) - start < 1.4; i++) {
		if (!half && seconds(CLOCK_MONOTONIC) - start > 0.4) { half = seconds(CLOCK_MONOTONIC); before = seconds(CLOCK_THREAD_CPUTIME_ID); frames = 0; }
		if (stall && i % 10 == 0) usleep(stall * 1000);
		long n = snd_pcm_writei(pcm, silence, 1024);
		if (n == -EPIPE) { snd_pcm_prepare(pcm); n = snd_pcm_writei(pcm, silence, 1024); }
		if (n < 0) return 2;
		frames += n;
	}
	double took = seconds(CLOCK_MONOTONIC) - half;
	printf("%.0f %.0f\n", (seconds(CLOCK_THREAD_CPUTIME_ID) - before) / took * 1000, frames / took);
	return 0;
}

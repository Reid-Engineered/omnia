/* MC0.2 probe harness for simavr (research reference only, outside the Omnia build).
 *
 * simavr is GPL-3.0. This file is linked against it only to produce reference traces on a
 * developer machine; nothing here is distributed with Omnia.
 *
 * Usage: probe <image.bin> <cycles> [--loopback] [--inject C] [--bench]
 * Prints JSON lines in the shared harness format (see ../README.md).
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include "sim_avr.h"
#include "avr_ioport.h"

static int bench;
static avr_t *avr;
static int trapped;

static uint64_t now_ns(void)
{
	struct timespec ts;
	clock_gettime(CLOCK_MONOTONIC, &ts);
	return (uint64_t)ts.tv_sec * 1000000000ull + (uint64_t)ts.tv_nsec;
}

static char pb5(void)
{
	if (!(avr->data[0x24] & 0x20))
		return 'Z';
	return (avr->data[0x25] & 0x20) ? '1' : '0';
}

static unsigned sreg(void)
{
	unsigned s = 0;
	for (int i = 0; i < 8; i++)
		s |= (avr->sreg[i] ? 1u : 0u) << i;
	return s;
}

static unsigned sp(void)
{
	return avr->data[0x5d] | (avr->data[0x5e] << 8);
}

static void bad_opcode(struct avr_irq_t *irq, uint32_t value, void *param)
{
	(void)irq;
	(void)param;
	trapped = 1;
	if (!bench)
		printf("{\"kind\":\"trap\",\"cycle\":%llu,\"pc\":%u,\"detail\":\"AVR_CORE_BAD_OPCODE 0x%04x\"}\n",
		       (unsigned long long)avr->cycle, avr->pc >> 1, value);
}

int main(int argc, char **argv)
{
	if (argc < 3)
		return 2;
	int loopback = 0;
	long inject_at = -1;
	for (int i = 3; i < argc; i++) {
		if (!strcmp(argv[i], "--loopback"))
			loopback = 1;
		else if (!strcmp(argv[i], "--bench"))
			bench = 1;
		else if (!strcmp(argv[i], "--inject") && i + 1 < argc)
			inject_at = atol(argv[++i]);
	}
	unsigned long long limit = strtoull(argv[2], NULL, 10);
	FILE *f = fopen(argv[1], "rb");
	if (!f)
		return 2;
	static uint8_t image[0x8000];
	size_t len = fread(image, 1, sizeof image, f);
	fclose(f);

	uint64_t t0 = now_ns();
	avr = avr_make_mcu_by_name("atmega328p");
	if (!avr) {
		fprintf(stderr, "atmega328p core not found\n");
		return 3;
	}
	avr_init(avr);
	avr->log = bench ? LOG_NONE : LOG_ERROR;
	avr->frequency = 1000000;
	memcpy(avr->flash, image, len);
	avr->codeend = len;
	avr_reset(avr);
	avr_irq_register_notify(avr->irq + AVR_CORE_BAD_OPCODE, bad_opcode, NULL);
	avr_irq_t *pd2 = avr_io_getirq(avr, AVR_IOCTL_IOPORT_GETIRQ('D'), 2);
	for (int i = 0; i < 8; i++)
		avr_raise_irq(avr_io_getirq(avr, AVR_IOCTL_IOPORT_GETIRQ('D'), i), 0);

	int nonzero = 0;
	for (int i = 0; i < 32; i++)
		nonzero += avr->data[i] != 0;
	if (!bench)
		printf("{\"kind\":\"init\",\"pc\":%u,\"sp\":%u,\"sreg\":%u,\"cycles\":%llu,\"regs_nonzero\":%d}\n",
		       avr->pc >> 1, sp(), sreg(), (unsigned long long)avr->cycle, nonzero);

	char state = pb5();
	if (!bench)
		printf("{\"kind\":\"edge\",\"cycle\":%llu,\"pin\":\"PB5\",\"state\":\"%c\"}\n",
		       (unsigned long long)avr->cycle, state);
	int injected = 0;
	unsigned long long edges = 0, instructions = 0;
	const char *stop = "budget";
	uint64_t t1 = now_ns();
	while (avr->cycle < limit) {
		if (inject_at >= 0 && !injected && avr->cycle >= (avr_cycle_count_t)inject_at) {
			avr_raise_irq(pd2, 1);
			injected = 1;
			if (!bench)
				printf("{\"kind\":\"inject\",\"cycle\":%llu,\"pin\":\"PD2\",\"state\":\"1\"}\n",
				       (unsigned long long)avr->cycle);
		}
		int st = avr_run(avr);
		instructions++;
		char now = pb5();
		if (now != state) {
			state = now;
			edges++;
			if (!bench)
				printf("{\"kind\":\"edge\",\"cycle\":%llu,\"pin\":\"PB5\",\"state\":\"%c\"}\n",
				       (unsigned long long)avr->cycle, state);
			if (loopback)
				avr_raise_irq(pd2, state == '1');
		}
		if (st == cpu_Done) {
			stop = "cpu_Done";
			break;
		}
		if (st == cpu_Crashed) {
			stop = "cpu_Crashed";
			break;
		}
	}
	uint64_t t2 = now_ns();
	if (bench) {
		printf("{\"kind\":\"bench\",\"cycles\":%llu,\"instructions\":%llu,\"edges\":%llu,\"setup_ns\":%llu,\"run_ns\":%llu}\n",
		       (unsigned long long)avr->cycle, instructions, edges,
		       (unsigned long long)(t1 - t0), (unsigned long long)(t2 - t1));
		return 0;
	}
	printf("{\"kind\":\"end\",\"cycle\":%llu,\"pc\":%u,\"sp\":%u,\"sreg\":%u,\"instructions\":%llu,\"clkpr\":%u,\"stop\":\"%s\",\"trapped\":%d,\"regs\":{",
	       (unsigned long long)avr->cycle, avr->pc >> 1, sp(), sreg(), instructions,
	       avr->data[0x61], stop, trapped);
	for (int i = 16; i <= 23; i++)
		printf("\"r%d\":%u%s", i, avr->data[i], i < 23 ? "," : "");
	printf("}}\n");
	return 0;
}

#include <zephyr/kernel.h>
#include <zephyr/shell/shell.h>

static int status(const struct shell *sh, size_t argc, char **argv)
{
	shell_print(sh, "LabDock | ESP32-S3 | USB Serial/JTAG | uptime %u ms", k_uptime_get_32());
	return 0;
}

static int echo(const struct shell *sh, size_t argc, char **argv)
{
	for (size_t i = 1; i < argc; ++i) {
		shell_fprintf(sh, SHELL_NORMAL, "%s%s", i == 1 ? "" : " ", argv[i]);
	}
	shell_print(sh, "");
	return 0;
}

static int scroll(const struct shell *sh, size_t argc, char **argv)
{
	for (int i = 1; i <= 64; ++i) {
		if (i % 16 == 0) {
			shell_error(sh, "[demo] %02d/64  Sample error", i);
		} else if (i % 8 == 0) {
			shell_warn(sh, "[demo] %02d/64  Sample warning", i);
		} else {
			shell_info(sh, "[demo] %02d/64  USB console online", i);
		}
		k_msleep(30);
	}
	return 0;
}

SHELL_STATIC_SUBCMD_SET_CREATE(lab_commands,
	SHELL_CMD_ARG(status, NULL, "Show board and uptime", status, 1, 0),
	SHELL_CMD_ARG(echo, NULL, "Echo text", echo, 2, 12),
	SHELL_CMD_ARG(scroll, NULL, "Print 64 colored demo lines", scroll, 1, 0),
	SHELL_SUBCMD_SET_END
);
SHELL_CMD_REGISTER(lab, &lab_commands, "LabDock serial console demo", NULL);

int main(void)
{
	return 0;
}

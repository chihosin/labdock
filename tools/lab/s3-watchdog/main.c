#include <zephyr/kernel.h>
#include <esp_cpu.h>
#include <hal/usb_serial_jtag_ll.h>
#include <soc.h>
#include <soc/rtc_cntl_reg.h>
#include <soc/system_reg.h>
#include <soc/timer_group_reg.h>

extern void second(void);
uint32_t second_stack[1024] __aligned(16);
volatile uint32_t heartbeat[2];

/* ESP32-S3 MWDT0, APB 80 MHz / 40000 = 2000 ticks/s. Only an explicit
 * arm command starts the watchdog. Reset boots into passive mode. */
#define UNLOCK 0x50d83aa1
#define HOLD 4000

static void feed(bool arm)
{
    REG_WRITE(TIMG_WDTWPROTECT_REG(0), UNLOCK);
    if (arm) {
        REG_WRITE(TIMG_WDTCONFIG1_REG(0), 40000U << TIMG_WDT_CLK_PRESCALE_S);
        REG_WRITE(TIMG_WDTCONFIG2_REG(0), HOLD);
        REG_WRITE(TIMG_WDTCONFIG0_REG(0), TIMG_WDT_EN |
                  (3U << TIMG_WDT_STG0_S) | (7U << TIMG_WDT_SYS_RESET_LENGTH_S));
    }
    REG_WRITE(TIMG_WDTFEED_REG(0), 1);
    REG_WRITE(TIMG_WDTWPROTECT_REG(0), 0);
}

int main(void)
{
    const uint32_t cause = REG_GET_FIELD(RTC_CNTL_RESET_STATE_REG, RTC_CNTL_RESET_CAUSE_PROCPU);
    esp_cpu_unstall(1);
    REG_SET_BIT(SYSTEM_CORE_1_CONTROL_0_REG, SYSTEM_CONTROL_CORE_1_CLKGATE_EN);
    REG_CLR_BIT(SYSTEM_CORE_1_CONTROL_0_REG, SYSTEM_CONTROL_CORE_1_RUNSTALL);
    esp_rom_ets_set_appcpu_boot_addr(second);
    esp_cpu_reset(1);

    uint32_t seq = 0;
    bool armed = false;
    for (;;) {
        ++heartbeat[0];
        if (armed && !(heartbeat[0] & 0xfff)) {
            feed(false);
        }
        uint8_t c;
        if (!usb_serial_jtag_ll_rxfifo_data_available() ||
            !usb_serial_jtag_ll_txfifo_writable() ||
            usb_serial_jtag_ll_read_rxfifo(&c, 1) != 1) {
            continue;
        }
        if (c == 'A' && !armed && !(REG_READ(TIMG_WDTCONFIG0_REG(0)) & TIMG_WDT_EN)) {
            feed(true);
            armed = true;
        } else if (c == 'X' && armed) {
            feed(false);
            armed = false;
        } else if (c != 'W') {
            continue;
        }
        uint32_t sample[] = {
            0x33544457, ++seq, heartbeat[0], heartbeat[1], cause, armed,
            REG_READ(TIMG_WDTCONFIG0_REG(0)), REG_READ(TIMG_WDTCONFIG0_REG(1)),
            REG_READ(RTC_CNTL_WDTCONFIG0_REG), REG_READ(RTC_CNTL_SWD_CONF_REG),
            REG_READ(TIMG_WDTCONFIG1_REG(0)), REG_READ(TIMG_WDTCONFIG2_REG(0)),
        };
        usb_serial_jtag_ll_write_txfifo((uint8_t *)sample, sizeof(sample));
        usb_serial_jtag_ll_txfifo_flush();
    }
}

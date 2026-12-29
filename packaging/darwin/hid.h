// SPDX-License-Identifier: GPL-3.0-or-later
// Darwin LP64 declarations used by hidapi 2.6.7's mac/hid.c only.
// No implementations. All device operations use the Mac's system frameworks.
#pragma once
#include <errno.h>
#include <mach/port.h>
#include <mach/kern_return.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef int32_t SInt32;
typedef uint8_t UInt8, Boolean;
typedef long CFIndex;
typedef unsigned long CFTypeID;
typedef const void *CFTypeRef, *CFStringRef, *CFArrayRef, *CFNumberRef, *CFDictionaryRef;
typedef const void *CFSetRef, *CFDataRef, *CFAllocatorRef;
typedef void *CFMutableDictionaryRef, *CFRunLoopRef, *CFRunLoopSourceRef;
typedef struct { CFIndex location, length; } CFRange;
typedef struct {
    CFIndex version;
    void *info;
    // hidapi zeroes all seven optional callback slots.
    void (*optional[7])(void);
    void (*perform)(void *);
} CFRunLoopSourceContext;
_Static_assert(sizeof(CFRunLoopSourceContext) == 80, "Darwin LP64 required");

#define CFSTR(s) ((CFStringRef)__builtin___CFStringMakeConstantString(s))
#define FALSE 0
enum { kCFCompareEqualTo = 0, kCFNumberSInt32Type = 3, kCFNumberShortType = 8,
       kCFStringEncodingASCII = 0x600, kCFStringEncodingUTF32LE = 0x1c000100 };
enum { kCFRunLoopRunFinished = 1, kCFRunLoopRunStopped, kCFRunLoopRunTimedOut,
       kCFRunLoopRunHandledSource };

extern const CFAllocatorRef kCFAllocatorDefault;
extern const CFStringRef kCFRunLoopDefaultMode;
extern double kCFCoreFoundationVersionNumber;
extern const struct KeyCallbacks kCFTypeDictionaryKeyCallBacks;
extern const struct ValueCallbacks kCFTypeDictionaryValueCallBacks;
CFTypeID CFGetTypeID(CFTypeRef);
CFTypeID CFNumberGetTypeID(void);
CFTypeID CFArrayGetTypeID(void);
CFTypeID CFStringGetTypeID(void);
CFTypeID CFDictionaryGetTypeID(void);
CFTypeID CFDataGetTypeID(void);
void CFRelease(CFTypeRef);
CFNumberRef CFNumberCreate(CFAllocatorRef, CFIndex, const void *);
Boolean CFNumberGetValue(CFNumberRef, CFIndex, void *);
CFIndex CFArrayGetCount(CFArrayRef);
const void *CFArrayGetValueAtIndex(CFArrayRef, CFIndex);
CFMutableDictionaryRef CFDictionaryCreateMutable(CFAllocatorRef, CFIndex,
    const struct KeyCallbacks *, const struct ValueCallbacks *);
Boolean CFDictionaryGetValueIfPresent(CFDictionaryRef, const void *, const void **);
void CFDictionarySetValue(CFMutableDictionaryRef, const void *, const void *);
CFIndex CFSetGetCount(CFSetRef);
void CFSetGetValues(CFSetRef, const void **);
const UInt8 *CFDataGetBytePtr(CFDataRef);
CFIndex CFDataGetLength(CFDataRef);
CFIndex CFStringGetLength(CFStringRef);
CFIndex CFStringGetBytes(CFStringRef, CFRange, uint32_t, UInt8, Boolean, UInt8 *, CFIndex, CFIndex *);
CFIndex CFStringCompare(CFStringRef, CFStringRef, unsigned long);
Boolean CFStringHasPrefix(CFStringRef, CFStringRef);
CFStringRef CFStringCreateWithCString(CFAllocatorRef, const char *, uint32_t);
CFRunLoopRef CFRunLoopGetCurrent(void);
CFRunLoopRef CFRunLoopGetMain(void);
SInt32 CFRunLoopRunInMode(CFStringRef, double, Boolean);
CFRunLoopSourceRef CFRunLoopSourceCreate(CFAllocatorRef, CFIndex, CFRunLoopSourceContext *);
void CFRunLoopAddSource(CFRunLoopRef, CFRunLoopSourceRef, CFStringRef);
void CFRunLoopStop(CFRunLoopRef);
void CFRunLoopWakeUp(CFRunLoopRef);
void CFRunLoopSourceSignal(CFRunLoopSourceRef);

typedef mach_port_t io_registry_entry_t, io_service_t;
typedef kern_return_t IOReturn;
typedef uint32_t IOOptionBits, IOHIDReportType;
typedef void *IOHIDDeviceRef, *IOHIDManagerRef;
enum { IO_OBJECT_NULL = 0, kIOReturnSuccess = 0, kIOReturnInvalid = (int32_t)0xe0000001,
       kIOHIDOptionsTypeNone = 0, kIOHIDOptionsTypeSeizeDevice = 1 };
enum { kIOHIDReportTypeInput, kIOHIDReportTypeOutput, kIOHIDReportTypeFeature };
#define kIOServicePlane "IOService"
#define kUSBInterfaceNumber "bInterfaceNumber"
#define kIOHIDVendorIDKey "VendorID"
#define kIOHIDProductIDKey "ProductID"
#define kIOHIDLocationIDKey "LocationID"
#define kIOHIDMaxInputReportSizeKey "MaxInputReportSize"
#define kIOHIDSerialNumberKey "SerialNumber"
#define kIOHIDManufacturerKey "Manufacturer"
#define kIOHIDProductKey "Product"
#define kIOHIDVersionNumberKey "VersionNumber"
#define kIOHIDReportDescriptorKey "ReportDescriptor"
#define kIOHIDTransportKey "Transport"
#define kIOHIDTransportUSBValue "USB"
#define kIOHIDTransportBluetoothValue "Bluetooth"
#define kIOHIDTransportI2CValue "I2C"
#define kIOHIDTransportSPIValue "SPI"
#define kIOHIDDeviceUsagePairsKey "DeviceUsagePairs"
#define kIOHIDDeviceUsagePageKey "DeviceUsagePage"
#define kIOHIDDeviceUsageKey "DeviceUsage"
#define kIOHIDPrimaryUsageKey "PrimaryUsage"
#define kIOHIDPrimaryUsagePageKey "PrimaryUsagePage"

kern_return_t IOObjectRelease(mach_port_t);
kern_return_t IORegistryEntryGetParentEntry(io_registry_entry_t, const char *, io_registry_entry_t *);
kern_return_t IORegistryEntryGetRegistryEntryID(io_registry_entry_t, uint64_t *);
CFTypeRef IORegistryEntryCreateCFProperty(io_registry_entry_t, CFStringRef, CFAllocatorRef, IOOptionBits);
CFMutableDictionaryRef IORegistryEntryIDMatching(uint64_t);
io_registry_entry_t IORegistryEntryFromPath(mach_port_t, const char *);
io_service_t IOServiceGetMatchingService(mach_port_t, CFDictionaryRef);
IOHIDManagerRef IOHIDManagerCreate(CFAllocatorRef, IOOptionBits);
void IOHIDManagerSetDeviceMatching(IOHIDManagerRef, CFDictionaryRef);
void IOHIDManagerScheduleWithRunLoop(IOHIDManagerRef, CFRunLoopRef, CFStringRef);
CFSetRef IOHIDManagerCopyDevices(IOHIDManagerRef);
IOReturn IOHIDManagerClose(IOHIDManagerRef, IOOptionBits);
IOHIDDeviceRef IOHIDDeviceCreate(CFAllocatorRef, io_service_t);
IOReturn IOHIDDeviceOpen(IOHIDDeviceRef, IOOptionBits);
IOReturn IOHIDDeviceClose(IOHIDDeviceRef, IOOptionBits);
CFTypeRef IOHIDDeviceGetProperty(IOHIDDeviceRef, CFStringRef);
io_service_t IOHIDDeviceGetService(IOHIDDeviceRef);
void IOHIDDeviceScheduleWithRunLoop(IOHIDDeviceRef, CFRunLoopRef, CFStringRef);
void IOHIDDeviceUnscheduleFromRunLoop(IOHIDDeviceRef, CFRunLoopRef, CFStringRef);
void IOHIDDeviceRegisterRemovalCallback(IOHIDDeviceRef, void (*)(void *, IOReturn, void *), void *);
void IOHIDDeviceRegisterInputReportCallback(IOHIDDeviceRef, uint8_t *, CFIndex,
    void (*)(void *, IOReturn, void *, IOHIDReportType, uint32_t, uint8_t *, CFIndex), void *);
IOReturn IOHIDDeviceGetReport(IOHIDDeviceRef, IOHIDReportType, CFIndex, uint8_t *, CFIndex *);
IOReturn IOHIDDeviceSetReport(IOHIDDeviceRef, IOHIDReportType, CFIndex, const uint8_t *, CFIndex);

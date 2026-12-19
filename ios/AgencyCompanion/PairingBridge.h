#ifndef AGENCY_PAIRING_BRIDGE_H
#define AGENCY_PAIRING_BRIDGE_H
#include <stdint.h>
typedef struct { uint8_t bytes[32]; } AgencyPairingBytes32;
typedef struct { uint8_t bytes[33]; } AgencyPairingBytes33;
typedef struct { uint64_t handle; AgencyPairingBytes33 message; } AgencyPairingStart;
typedef struct { uint32_t success; AgencyPairingBytes32 key; } AgencyPairingFinish;
AgencyPairingStart agency_pairing_start(uint32_t code, AgencyPairingBytes32 pin);
AgencyPairingFinish agency_pairing_finish(uint64_t handle, AgencyPairingBytes33 message);
void agency_pairing_cancel(uint64_t handle);
#endif

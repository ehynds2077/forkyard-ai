#ifndef FORKYARD_PAIRING_BRIDGE_H
#define FORKYARD_PAIRING_BRIDGE_H
#include <stdint.h>
typedef struct { uint8_t bytes[32]; } ForkyardPairingBytes32;
typedef struct { uint8_t bytes[33]; } ForkyardPairingBytes33;
typedef struct { uint64_t handle; ForkyardPairingBytes33 message; } ForkyardPairingStart;
typedef struct { uint32_t success; ForkyardPairingBytes32 key; } ForkyardPairingFinish;
ForkyardPairingStart forkyard_pairing_start(uint32_t code, ForkyardPairingBytes32 pin);
ForkyardPairingFinish forkyard_pairing_finish(uint64_t handle, ForkyardPairingBytes33 message);
void forkyard_pairing_cancel(uint64_t handle);
#endif

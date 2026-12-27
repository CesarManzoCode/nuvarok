---
id: ctl-plataforma-tpm
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/tpm
depende_de: [controlador, plataforma]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-tpm

## Qué hace y qué promete
TPM 1.2 y 2.0. Fuentes en [I-083](../investigacion/externa/I-083.md).

| Cómo llega | Con qué se le habla |
|---|---|
| `acpi-concedido/MSFT0101` o `PNP0C31`, sin `TPM2` o con método 6 | TIS por memoria (`fifo.rs`) |
| `TPM2` con método 2, 7 u 8 | CRB (`crb.rs`) |
| SPI (`SMO0768` y sus `compatible`) | TIS por SPI |
| I²C (sus `compatible`) | TIS por I²C |

- Arranca el TPM solo si el firmware no lo hizo, lanza su autoprueba y lee fabricante y
  firmware.
- `Orden::Tpm`: manda la orden tal cual y devuelve la respuesta entera, repitiendo mientras
  el TPM lo pida.
- Al dormir, `Shutdown(STATE)` o `SaveState`; al despertar, si el firmware no lo arrancó,
  lo arranca y dice si se perdieron los PCR.

## Se toca libremente
Textos y plazos.

## No tocar sin revisar
El orden de la interfaz FIFO (localidad, preparado, bytes, `GO`, respuesta, soltar) y el de
CRB (localidad, despertar, orden, inicio, reposo).

## Dónde tener más cuidado
- Los largos vienen del aparato: se comprueban antes de reservar o copiar.
- `Startup(CLEAR)` borra los PCR: solo si no hay otro remedio.

## Pruebas
Ninguna: sin probar en hardware.

## Lo que falta
- Sin gestor de recursos: los manejadores y sesiones de un cliente quedan y los ven los
  demás.
- TIS sin interrupciones ni otra localidad que la 0; no se cancela una orden vencida salvo
  dejando la cola preparada.
- CRB: respuestas por trozos, `NoSoportado`.
- Métodos de arranque 11, 13 (Pluton) y 15: `NoSoportado`.
- SPI con estados de espera: se repite la transacción entera porque el bus no sostiene la
  selección; si el TPM pide esperar siempre, falla. Sin el protocolo propio de `google,cr50`.
- I²C sin sumas de control.

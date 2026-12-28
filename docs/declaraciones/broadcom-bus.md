---
id: broadcom-bus
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/broadcom-bus
depende_de: [controlador]
decisiones: [D-011, D-017, D-029, D-035]
errores: [E-314]
zonas_protegidas: []
---

# broadcom-bus

## Qué hace y qué promete
Lo común de los chips de Broadcom: reconocer el chip, recorrer sus núcleos (AI
y SB), apagarlos y reiniciarlos, medir su memoria, soltar su procesador,
preparar la NVRAM y leer la SPROM u OTP (revisiones 8 a 11; en la BCM4331
suelta mientras tanto las líneas del amplificador de fuera, que comparten
patillas). Deja leer y
cambiar las marcas de control de un núcleo y leer su estado, para quien gobierna
relojes y reinicios propios de ese núcleo (las capas físicas de las SoftMAC).
Quien la usa da el acceso al plano de fondo (`Placa`): sirve igual sobre PCIe o
SDIO.

## Se toca libremente
Añadir identificadores de chip y de núcleo, contra la fuente.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- El orden de apagado y reinicio de cada núcleo: un chip mal reiniciado no
  contesta hasta cortar la corriente.
- Todo lo leído del chip (tabla de enumeración, SPROM) es dato sin confiar.

## Pruebas
Sin pruebas en hardware.

## Lo que falta
- SPROM de revisiones anteriores a la 8 (tarjetas antiguas): `Sprom::leer`
  contesta que no está soportada.
- En SB, el PMU y la medida de memoria solo se conocen del BCM4329.

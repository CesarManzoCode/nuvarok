---
id: ctl-entrada-i8042
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/i8042
depende_de: [biblioteca, controlador, ps2]
decisiones: [D-011, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-entrada-i8042

Módulo de la familia `entrada`: teclado y punteros PS/2 detrás de un 8042
(portátiles y placas con conector PS/2), por los identificadores del ACPI de
teclados y punteros. Lo usa [entrada](entrada.md). Investigación:
[I-082](../investigacion/externa/I-082.md).

## Qué hace y qué promete
- El firmware da dos aparatos: el del teclado (puertos 0x60 y 0x64 e IRQ 1)
  maneja todo y ofrece los aparatos (0 el teclado, 1 a 4 los punteros); el del
  ratón solo trae la IRQ 12 y avisa al primero.
- `control.rs`: deshabilitar, vaciar, configurar sin IRQ ni traducción, prueba
  propia (5 intentos), detectar el puerto auxiliar y el multiplexor activo,
  reintentos (FE) y rechazos (FC). Lo tecleado mientras se manda una orden no se
  pierde.
- Teclado en juego 2 (3 si no, 1 si el controlador traduce), repetición propia
  puesta en lo más lento, LED, conexión en caliente.
- Ratón: reinicio, protocolos propios (`PROPIOS`) y el estándar; un paquete a
  medias se corta tras 100 ms de silencio.
- Sin una interrupción se sondea cada 10 ms; con ellas, de respaldo cada 500 ms.
- `relevo.rs`: cuando `buses` halla el mismo panel en el SMBus del chipset
  ([buses](buses.md)), comprueba que contesta ahí, hace callar al puerto
  auxiliar y lo deja al módulo de SMBus; si no contesta o ese módulo se va, el
  puerto sigue o vuelve por PS/2.
- El nombre del equipo (SMBIOS) lo publica `buses` y llega por una regla propia:
  con él se activa Lifebook y se aplican las particularidades por modelo.
- Suspender apaga el envío (F5) y cierra los puertos, salvo el teclado si debe
  despertar; reanudar lo inicia todo de nuevo.

## Dónde tener más cuidado
- Se toma después de que `usb` tiene el controlador USB, así que la emulación de
  teclado del firmware ya no está.
- El núcleo usa el puerto 0x64 solo para reiniciar la máquina.

## Lo que falta
- Lo que falta de los protocolos de paneles está en [ps2](ps2.md).
- Sin ACPI que describa el controlador no se busca a ciegas.

## Pruebas
Sin pruebas automáticas; en una máquina con 8042, el informe de `entrada`.

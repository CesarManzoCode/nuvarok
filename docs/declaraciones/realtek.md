---
id: realtek
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/realtek
depende_de: [controlador, biblioteca]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314]
zonas_protegidas: []
---

# realtek

## Qué hace y qué promete
Lo común de los Ethernet Realtek desde el 8169: registros, ventanas a ERI, OCP,
EPHY y PHY, intérprete del firmware `rtl_nic`, anillos, enlace, filtros, sumas,
envío grande, VLAN, tramas grandes, contadores, ASPM, despertar por red, gestión
remota, suspensión, detección de cuelgue y reinicio. Cada módulo le da su tabla
de versiones (`iniciar`). Una versión que no está en la tabla se rechaza con su
XID. El ASPM del enlace nunca se enciende: solo se acompaña si ya está.

## Se toca libremente
Textos, medidas de los anillos, plazos.

## No tocar sin revisar
No tiene zonas protegidas. El camino probado del RTL8111H no está aquí: es el
de [controlador](controlador.md).

## Dónde tener más cuidado
- El dueño de un descriptor se escribe al final, tras `publicar`.
- El firmware es un dato sin confiar: todo salto se comprueba y hay tope de pasos.
- Todo lo que depende de la versión va por `orden`; al agregar una, revisar cada
  comparación.

## Pruebas
Ninguna automática y nada probado en hardware. Los datos se cotejaron como dice
[I-078](../investigacion/externa/I-078.md).

### Lo que falta
- Una sola cola de envío: otra responde `NoSoportado`.
- Sin filtro de VLAN ni de direcciones propias adicionales en el chip: la VLAN se
  filtra por programa y las direcciones extra ponen el chip en modo promiscuo.
- Sin envío grande antes del 8168h, en el 8125A ni con tramas grandes (no se
  anuncia; pedirlo da `NoSoportado`).
- Antes de despertar por red no se baja la velocidad del enlace.
- No se administra el anuncio de EEE más allá del ajuste del PHY, ni la
  temperatura.
- La función PCI para las escrituras por CSI se supone 0.

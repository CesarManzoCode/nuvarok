---
id: ctl-entrada-xen-vkbd
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/xen-vkbd
depende_de: [biblioteca, controlador, evdev]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-entrada-xen-vkbd

El teclado y el puntero paravirtuales de Xen (`xen/vkbd`), como módulo de la familia
`entrada`. Investigación: [I-084](../investigacion/externa/I-084.md).

## Qué hace y qué promete
- Teclado, puntero relativo o absoluto con rueda y pantalla táctil, según lo que ofrezca el
  dorso.
- Al dormir cierra la conexión y retira la página; al volver conecta de nuevo.

## Dónde tener más cuidado
- La página la escribe el dorso: cada suceso se copia antes de mirarlo y los índices se
  comprueban.
- Una página que el dorso no suelta no se reutiliza.

### Lo que falta
- Coordenadas en bruto (`request-raw-pointer`) y la forma y orientación de los dedos.
- No se publica `page-ref` (la forma antigua, por número de página): solo `page-gref`.
- El tamaño de la pantalla se lee al conectar; si cambia después, el puntero queda con el
  anterior.
- Sin compilar ni probar.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.

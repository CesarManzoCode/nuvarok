---
id: ctl-buses-vbox
tipo: declaracion
capa: pieza
codigo: usuario/controladores/buses/vbox
depende_de: [biblioteca, controlador, comun-globo]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-buses-vbox

El aparato VMMDev de VirtualBox (80ee:cafe), como módulo de la familia `buses`.
Investigación: [I-084](../investigacion/externa/I-084.md).

## Qué hace y qué promete
- Le dice a VirtualBox la versión de la interfaz y que el controlador del huésped está activo.
- Pone la hora de pared con la del anfitrión al empezar, al despertar y cada minuto.
- Memoria prestada: cada segundo lee la meta y presta o recupera hasta 16 bloques de 1 MiB.

## Dónde tener más cuidado
- Los pedidos van por una página bajo 4 GiB que el anfitrión lee y escribe.
- Un bloque que VirtualBox no devuelve sigue prestado: no se usa.

### Lo que falta
- Sin la interrupción: se pregunta cada segundo.
- Apagar y reiniciar llegan por el ACPI del equipo virtual, no por aquí.
- Sin puntero absoluto, carpetas compartidas ni portapapeles (HGCM), sin estadísticas ni
  latido.
- Si no hay bloques de 1 MiB libres, el globo no crece.
- Sin compilar ni probar.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.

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
- Atiende su interrupción de línea: sucesos del puntero, de HGCM y del globo.
- Le dice que la pantalla se adapta, para que mande los tamaños de la ventana.
- Ofrece dos canales del anfitrión ([buses](buses.md)):
  - `raton-vbox`: operación 1 activa el puntero absoluto y 2 lo apaga. Suceso: `x` y `y`
    (u16, 0 a 65535), botones, rueda, rueda horizontal y «los botones valen» (0: llegan por
    PS/2).
  - `vbox-hgcm`: 1 conecta por nombre de servicio y devuelve el cliente; 2 lo suelta; 3 llama
    (cliente, función, cuántos y cada parámetro: clase 1 u32, 2 u64, 3 datos al anfitrión, 4
    datos del anfitrión, 5 ambos; los datos con su largo u32 delante); 4 cancela por ficha.
    La respuesta de 3 es 1, resultado y cada parámetro (los que vuelven: cuánto dijo el
    anfitrión, cuánto va y los bytes), o 0 y una ficha si sigue en curso; el suceso es la
    ficha y esa respuesta. La ficha 0 avisa que al dormir se perdieron los clientes.

## Dónde tener más cuidado
- Los pedidos van por una página bajo 4 GiB que el anfitrión lee y escribe.
- Un bloque que VirtualBox no devuelve sigue prestado: no se usa.
- La memoria de una llamada de HGCM sin terminar no se libera hasta cancelarla; al dormir se
  cancelan todas y se sueltan los clientes.

### Lo que falta
- Sin la interrupción (si el equipo virtual no la da) el puntero se pregunta cada 20 ms y lo
  demás cada segundo.
- Apagar y reiniciar llegan por el ACPI del equipo virtual, no por aquí.
- Sin estadísticas ni latido.
- Si no hay bloques de 1 MiB libres, el globo no crece.
- Sin compilar ni probar.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.

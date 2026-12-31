---
id: entorno
tipo: declaracion
capa: pieza
codigo: usuario/entorno
depende_de: [comun, biblioteca]
decisiones: [D-029, D-035, D-065]
errores: [E-288, E-430, E-445, E-448, E-482]
zonas_protegidas: []
---

# entorno

## Qué hace y qué promete
Lo que comparten las piezas propias del sistema: los contratos de cada servicio
están aquí y en un solo lugar (números de orden, cuerpos y nombres de canal), y
el servicio y quien lo usa los toman de este crate.

- `codec`: enteros y trozos con su largo.
- `llamar`: el cliente general; un fallo trae el texto completo (D-035). Cada
  conexión reutiliza el búfer de sus respuestas (uno de 60 KiB por petición es
  un mapeo de memoria aparte) y lo deja en cero tras copiar lo recibido. También
  manda sin esperar (`enviar` y `mirar`): la respuesta queda en la cola del canal
  porque su identificador va sin el bit 31, que es de los del núcleo
  (2026-12-23; escrito, sin probar en la máquina real).
- `servidor`: el servicio general, de un solo hilo, con `CONECTAR`. Las claves desde
  `BASE_APARTE` (2^40) van enteras a `paquete`: son de quien tenga un gestor de aparatos en
  el mismo puerto.
- `sesion`: lo que recibe todo programa de una sesión. `sesion::IMPRESION` no llega de
  entrada: se pide con `sistema.canal`.
- `ancla`, `configuracion`, `sistema`, `ventanas`, `linux`, `distribuciones`:
  contrato y cliente de cada uno.
- `pantallas`: las preferencias de cada monitor (`pantalla.monitores`) y lo que `sistema` cuenta
  de los que hay (`orden::PANTALLAS`); 2026-12-26, escrito, sin compilar ni probar.
- `bloqueo`: lo que `sistema` dice al escritorio (sesión bloqueada o abierta, y
  las acciones de las teclas que él no ve).
- `aparatos`: los discos, USB, pantallas, sensores y datos del equipo como datos, sin conexiones: lo que contesta
  `orden::APARATOS` ([E-448](../errores/E-448.md); probado en la máquina real el 2026-12-31, menos los datos del equipo).
- `terminal` (las teclas que solo modifican a otras, `Tecla::es_modificador`, no se mandan al programa,
  [E-445](../errores/E-445.md)): el canal entre una terminal y su programa (texto con secuencias de
  xterm hacia la terminal; teclas, tamaño, ratón, foco, pegado y respuestas
  hacia el programa, los últimos solo si los pidió).
- `integracion`: los mensajes entre el servicio de integración con el anfitrión, `sistema` y
  el escritorio, y si hay anfitrión.

`servidor::Servidor::aplazar` (2026-12-28, escrito, sin compilar ni probar): quien atiende
puede dejar que su contestación salga más tarde y desde otro hilo, sin detener al servicio
([E-430](../errores/E-430.md)). Lo aplazado puede acabar en fallo, que cambia un
éxito por él. No vale para contestaciones con manijas.

Mientras se mide ([medicion](medicion.md)), `ventanas` anota por programa cuánto pasa del último suceso que leyó a que entrega
su contenido, y cuánto tarda la entrega (`nota::DIBUJAR`; 2026-12-29, sin probar en la máquina real).

## Se toca libremente
Ayudas de los clientes.

## No tocar sin revisar
Los números y cuerpos de las órdenes: se agregan al final, no se cambian.

## Dónde tener más cuidado
Quien manda sin esperar no puede leer ese canal para otra cosa. Con `pedir`, la petición
espera su respuesta: dos servicios que se llamen uno al otro a la
vez se quedan esperando hasta que venza el plazo.

`Terminal::escribir` espera sin plazo mientras el canal está lleno (2026-12-23; escrito, sin probar en la máquina
real; [E-288](../errores/E-288.md)). Por eso quien está al otro lado sigue leyendo ese canal y nunca espera para
escribir en él: guarda lo que no cabe y lo reintenta, o lo descarta. Si deja de atenderlo, lo cierra.

## Pruebas
Las de cada servicio que usa sus contratos.

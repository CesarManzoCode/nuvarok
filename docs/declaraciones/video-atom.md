---
id: video-atom
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/atom
depende_de: [biblioteca, pantalla]
decisiones: [D-011, D-017, D-029, D-035, D-045]
errores: []
zonas_protegidas:
  - ruta: usuario/controladores-comun/atom/src/interprete.rs#tabla
    huella: ""
    motivo: "Los topes (instrucciones, tiempo, anidamiento) y el rastro. Sin ellos una tabla que espera un registro que no cambia cuelga el servicio de video sin decir por qué."
  - ruta: usuario/controladores-comun/atom/src/instruccion.rs#instruccion
    huella: ""
    motivo: "El largo de cada instrucción. Un byte de más o de menos hace ejecutar datos como órdenes, y esas órdenes escriben registros de la pantalla."
  - ruta: usuario/controladores-comun/atom/src/ordenes.rs#enviar
    huella: ""
    motivo: "Solo se envían parámetros a la revisión de tabla para la que están escritos; con otra, los mismos bytes piden otra cosa al transmisor o al reloj."
---

# video-atom

Lectura del BIOS de video (formato ATOM de AMD) e intérprete de sus tablas de
órdenes. Biblioteca que comparten los módulos de las gráficas AMD
([ctl-video-amdgpu](ctl-video-amdgpu.md), ctl-video-radeon-gcn). Lo aprendido del
formato está en [I-049](../investigacion/externa/I-049.md).

## Qué hace y qué promete

- **Imagen** (`Atom::nuevo`): exige la firma de ROM, el largo que la imagen
  declara, la suma de sus bytes en cero, la firma de AMD y la cabecera ATOM.
  Una imagen que no cumple se rechaza diciendo qué falló. Toda lectura
  posterior tiene límite: nada sale de la imagen.
- **Datos:** `firmware()` (relojes de arranque, dirección de la memoria de
  video, lo que el firmware se reserva de ella), `conectores()` (tipo,
  codificador, PHY, línea DDC, pin de conexión, capacidades), `pin_gpio()`,
  `pantalla()`, `smu()`, `integrado()` y `tabla_datos(indice)` para lo demás.
  Lee también los conectores 1.4 y 1.5 y la memoria reservada 2.2, de las gráficas posteriores
  ([I-087](../investigacion/externa/I-087.md)).
  Una revisión de tabla que no se conoce es un error con su número.
- **Órdenes** (`ejecutar` y los envíos tipados: `codificador`, `transmisor`,
  `reloj_pixel`, `tiempos_crtc`, `encender_crtc`, `blanquear_crtc`,
  `energia_tubo`, `reloj_de_pantalla`, `frecuencia_vco`): el intérprete
  conoce todos los códigos con formato definido, todos los espacios de acceso,
  las llamadas entre tablas, las esperas y la E/S indirecta. Los códigos de
  repetir, guardar y reponer registro no tienen formato conocido y son un
  error, no se saltan.
- **Iniciar una tarjeta** (`iniciar_tarjeta`): la tabla de encendido, tras perder la energía.
- **Transmisor:** con la revisión 1.7 dice además qué enlace de alta velocidad lo alimenta (`hpo`; las anteriores no lo
  miran), y conoce la señal HDMI 2.1 (`ModoSenal::Frl`) y las acciones de luz del panel.
- **Datos de pantalla** 4.1 a 4.5: relojes de referencia y si el BIOS puede poner los tiempos (`enciende_pantallas`).
- **Nunca queda en un ciclo:** como máximo 4 000 000 de instrucciones, 5 s y
  16 tablas anidadas. El error trae las últimas 24 instrucciones con los
  registros que leyeron y escribieron (D-035).
- No toca el aparato más que por `Registros`; al nacer no ejecuta nada.

## Se toca libremente

Nombres en el informe, estructuras de datos nuevas, envíos tipados de otras
órdenes, comprobaciones.

## No tocar sin revisar

- `interprete.rs#tabla`: topes y rastro (ver arriba).
- `instruccion.rs#instruccion`: el largo de cada instrucción; el verificador de
  la prueba recorre con él todas las tablas de la imagen real.
- `ordenes.rs#enviar`: la comprobación de revisión.

## Dónde tener más cuidado

- El destino de una instrucción toma su parte de la palabra del par (parte del
  origen, campo de destino), no solo del campo de destino.
- Mover una palabra entera no lee antes el destino: leer un registro puede
  tener efectos.
- Las órdenes escriben registros de verdad: un parámetro equivocado puede dejar
  la pantalla negra.

## Pruebas

`atom::probar(rom)`, que corre el servicio de video a pedido; ninguna toca
registros:

- **intérprete:** una tabla armada a mano contra registros de mentira (cálculo,
  partes de palabra, máscara, registros, corrimientos, salto, selector y
  llamada entre tablas), comprobando cada resultado.
- **topes y rastro:** un ciclo sin salida y un código sin definición terminan
  en error con rastro.
- **validación de la imagen:** suma mala, imagen cortada y vacía se rechazan.
- **BIOS de video:** la imagen de la máquina se lee y dice su nombre.
- **tablas de órdenes:** todos los caminos de todas sus tablas se descifran
  hasta su fin sin salir de ellas, y están las que usa la pantalla.
- **conectores:** un HDMI y un DP, cada uno con DDC y pin de conexión.
- **tablas de datos:** relojes y memoria de video distintos de cero.

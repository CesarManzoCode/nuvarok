---
id: intel-pantalla
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/intel-pantalla
depende_de: [biblioteca, controlador, pantalla]
decisiones: [D-011, D-035, D-061]
errores: []
zonas_protegidas: []
---

# intel-pantalla

Lo que comparten los módulos de las gráficas integradas de Intel para la pantalla.
Investigación: [I-089](../investigacion/externa/I-089.md).

## Qué hace y qué promete

| Módulo | Qué hace | Qué pone el módulo de la gráfica |
|---|---|---|
| `opregion` | ASLS, VBT (RVDA o buzón 4), EDID del panel, aviso de controlador listo, pedidos de brillo | el aparato PCI y el recurso de memoria física |
| `vbt` | puertos (`Hijo`), datos generales, panel elegido (modo, eDP, PSR, luz, valor LVDS), pines y canales AUX | la tabla de su plataforma (`Pines`) y el número de panel |
| `mipi` | de los bloques 52, 53 y 43: enlace, esperas y secuencias de órdenes de un panel MIPI DSI | el número de panel y el puerto; ejecuta él las secuencias |
| `gmbus` | `pantalla::ddc::Ddc` por GMBUS, o por los pines GPIO si el GMBUS no anda | base de GMBUS0 y par de pines |
| `aux` | `pantalla::canal_aux::Aux` | registro de control del canal y de dónde sale su reloj |

- `vbt::obtener` busca en el OpRegion y después en la sombra de la ROM (0xC0000).
- Nada del VBT se cree: cada lectura va comprobada; un bloque dañado se ignora.
- El par de pines del GMBUS y el canal AUX salen de `vbt::Pines`, porque el VBT usa
  una numeración distinta según el PCH o la plataforma.

## Se toca libremente
Los textos y agregar campos.

## No tocar sin revisar
Nada señalado.

## Dónde tener más cuidado
- Las tablas de `vbt::Pines` son de datos: cambiarlas deja puertos sin EDID.
- El canal AUX no apaga ningún ahorro de reloj: en los PCH que lo exigen para GMBUS
  o AUX (Sunrise, Cannon Point, Broxton) lo hace el módulo antes de usarlos.
- Desde Meteor Lake el registro de control del canal AUX lleva el pedido de energía del canal (bit
  19): `aux` lo conserva; quién lo pide es el módulo.
- Encender la alimentación del panel (VDD) antes de hablar con un eDP es del módulo.

### Lo que falta
- De las secuencias MIPI, los pasos por I²C, SPI y PMIC solo se señalan (`Elemento::Otro`):
  no se leen sus datos, porque esos buses no son de la gráfica.
- Las secuencias de versión 4 (generación 11 en adelante) no se leen.
- SWSCI (ventana de software del firmware) no se usa: el panel sale solo del VBT.
- Nada probado en una máquina ni compilado.

## Pruebas
No tiene.

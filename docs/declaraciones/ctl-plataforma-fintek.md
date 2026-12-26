---
id: ctl-plataforma-fintek
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/fintek
depende_de: [controlador, plataforma, comun-superio]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-fintek

Super I/O Fintek F718xx, F8000 y F818xx. Fuentes en [I-117](../investigacion/externa/I-117.md).

## Qué hace y qué promete
- Temperaturas, tensiones y ventiladores; mando de ventiladores.
- Vigilante en los modelos cuyo pin de salida se sabe configurar.

## Se toca libremente
Textos.

## No tocar sin revisar
La configuración del pin del vigilante: es por modelo.

## Dónde tener más cuidado
Un pin mal elegido cambia otra función de la placa.

## Pruebas
Ninguna: sin compilar ni probar en hardware.

## Lo que falta
- El vigilante del F71862 (hay que saber qué pin usa la placa) y de los modelos sin pin conocido: contesta «no soportado».
- Curvas automáticas, límites y alarmas: no se programan.
- Las tensiones salen sin el divisor de la placa.

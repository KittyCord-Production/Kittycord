export const addGatewayListener = equicord.gateway.on.bind(equicord.gateway);
export const addGatewayInterceptor = equicord.gateway.before.bind(equicord.gateway);
export const addGatewaySendInterceptor = equicord.gateway.beforeSend.bind(equicord.gateway);
export const addGatewaySendListener = equicord.gateway.onSend.bind(equicord.gateway);
export const sendGatewayPayload = equicord.gateway.send.bind(equicord.gateway);
export const dispatchGatewayEvent = equicord.gateway.dispatch.bind(equicord.gateway);
